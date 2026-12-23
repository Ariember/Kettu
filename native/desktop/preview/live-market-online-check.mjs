// Opt-in check against the public catalog. No account, Bot connection or agent turn.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { promisify } from 'node:util'
import { once } from 'node:events'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { setTimeout as delay } from 'node:timers/promises'
import JSZip from 'jszip'
import { writePluginProbe } from './plugin-probe.mjs'

const telegram = 'lbqgphgn6n'
const github = '2vvizkluv2'

const args = process.argv.slice(2)
if (args.length && (args.length !== 2 || args[0] !== '--package' || !args[1])) {
  throw new Error('Expected --package DIRECTORY or no arguments')
}
const runtime = args.length ? resolve(args[1], 'runtime') : undefined
const executable = runtime
  ? join(runtime, process.platform === 'win32' ? 'node.exe' : 'node')
  : process.execPath
const entry = runtime
  ? ['--no-global-search-paths', join(runtime, 'desktop.cjs')]
  : [join(import.meta.dirname, 'run-live.mjs')]

async function start(profile) {
  const desktop = spawn(executable, [...entry, 'zh-CN'], {
    cwd: runtime,
    env: {
      ...process.env,
      KETTU_USER_DATA: undefined,
      KETTU_GPUI_DATA_DIR: profile,
      NODE_OPTIONS: undefined,
      NODE_PATH: undefined,
    },
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'ignore'],
    timeout: 240000,
  })
  const done = once(desktop, 'close')
  const input = createInterface({ input: desktop.stdout })[Symbol.asyncIterator]()
  async function read() {
    const line = await input.next()
    if (line.done) throw new Error('The live host closed before replying')
    const data = JSON.parse(line.value)
    if (data.op === 'error') throw new Error('Live host error: ' + data.error)
    return data
  }
  async function close() {
    desktop.stdin.end()
    const [code] = await done
    assert.equal(code, 0, 'The live host failed to stop cleanly')
  }
  let token = 0
  async function call(service, data) {
    const request = { v: 1, op: 'service', service, id: 0, token: ++token, data }
    desktop.stdin.write(JSON.stringify(request) + '\n')
    for (;;) {
      const frame = await read()
      if (frame.op === 'service' && frame.service === service && frame.token === token) {
        if (frame.error) throw new Error(data.action + ' ' + frame.error)
        return frame.data
      }
    }
  }
  async function addProject(pluginId, allow) {
    const service = 'market'
    const run = {
      v: 1,
      id: 0,
      op: 'service',
      service,
      token: ++token,
      data: { action: 'controls.runAction', pluginId, actionId: 'register' },
    }
    desktop.stdin.write(JSON.stringify(run) + '\n')
    let requestId
    let ack = false
    let outcome
    while (!ack || !outcome) {
      const frame = await read()
      if (frame.op !== 'service' || frame.service !== service) continue
      if (frame.data?.event === 'views.projectAddAsked') {
        const ask = frame.data.ask
        assert.equal(ask.pluginId, pluginId)
        assert.equal(ask.name, 'Plugin workspace')
        assert.equal(requestId, undefined)
        requestId = ask.requestId
        const reply = {
          ...run,
          token: ++token,
          data: { action: 'views.answerProjectAdd', requestId, allow },
        }
        desktop.stdin.write(JSON.stringify(reply) + '\n')
      } else if (frame.token === run.token) {
        assert.equal(frame.error, undefined)
        assert.ok(requestId, 'Missing project request')
        assert.equal(frame.data.ok, true)
        outcome = frame.data.message
        assert.equal(outcome, allow ? 'added' : 'declined')
      } else if (requestId && frame.token === token) {
        assert.equal(frame.error, undefined)
        assert.equal(frame.data.ok, true)
        assert.equal(frame.data.requestId, requestId)
        assert.equal(frame.data.allow, allow)
        ack = true
      }
    }
    assert.deepEqual((await call(service, { action: 'views.pendingProjectAdds' })).asks, [])
  }
  try {
    assert.equal((await read()).op, 'catalog')
    return {
      close,
      addProject,
      call,
      market: (action, args = {}) => call('market', { action, ...args }),
      bots: (action, args = {}) => call('bots', { action, ...args }),
    }
  } catch (error) {
    try {
      await close()
    } catch (shutdown) {
      throw new AggregateError([error, shutdown], 'The service failed during startup', {
        cause: shutdown,
      })
    }
    throw error
  }
}

async function install(market, target) {
  const plan = await market('inspectPlugin', target)
  assert.ok(plan.installable, 'Plugin inspection failed')
  if (target.listingId) assert.ok(plan.official)
  const { plugin } = await market('installPlugin', {
    handle: plan.handle,
    confirm: true,
    listingId: target.listingId,
    version: plan.version,
  })
  assert.equal(plugin.enabled, true)
  const pluginId = plugin.id
  const controls = await market('controls.get', { pluginId })
  assert.equal(controls.version, plan.version)
  assert.equal(controls.enabled, true)
  if (target.listingId) {
    assert.equal(controls.sourceKind, 'kettu')
    assert.equal((await market('controls.checkUpdates', { pluginId })).outcome, 'up-to-date')
  }
  return { pluginId, version: plan.version }
}

async function exerciseCatalog(market) {
  const overview = await market('overview')
  assert.equal(overview.plugins.installed.length, 0)
  const page = await market('communityPage', {
    kind: 'agent-plugin',
    sort: 'official',
    refresh: true,
  })
  assert.equal(page.signedIn, false)
  assert.equal(page.hasError, false)
  assert.ok(page.items.some((item) => item.id === telegram))
  const popular = await market('communityPage', { sort: 'popular' })
  assert.equal(popular.hasError, false)
  assert.ok(popular.items.length > 0)
  if (popular.hasMore) {
    assert.ok(popular.next)
    const older = await market('communityPage', { sort: 'popular', cursor: popular.next })
    assert.equal(older.hasError, false)
    assert.ok(older.items.some((item) => !popular.items.some((first) => item.id === first.id)))
  }
  for (const [listingId, query] of [
    [telegram, 'telegram'],
    [github, 'github'],
  ]) {
    const results = await market('search', { query })
    assert.ok(results.community.some((item) => item.id === listingId))
    const { detail } = await market('detail', { kind: 'community', id: listingId })
    assert.equal(detail.state, 'listed')
    assert.equal(detail.item.id, listingId)
  }
}

async function exerciseBot(bots) {
  const { bot } = await bots('create', {
    agentId: 'codex',
    name: 'Test Helper',
    handle: 'test-helper',
  })
  const botId = bot.id
  const roleMarkdown = 'Temporary verification profile.'
  const { bot: updated } = await bots('update', {
    botId,
    name: 'Desk helper',
    roleMarkdown,
    expectedRoleHash: bot.roleHash,
  })
  assert.equal(updated.roleMarkdown, roleMarkdown)
  const { channels } = await bots('channelSettings', { botId, operation: 'list' })
  assert.ok(channels.some((item) => item.title === 'Telegram'))
  const { chatId } = await bots('newChat', { botId })
  const { bot: edited } = await bots('renameChat', { botId, chatId, title: 'Roundtrip' })
  assert.equal(edited.chats.find((chat) => chat.id === chatId)?.title, 'Roundtrip')
  // The host removes empty chats on archive.
  await bots('archiveChat', { botId, chatId })
  for (const archived of [false, true]) {
    const { chats } = await bots('listChats', { botId, archived })
    assert.ok(!chats.some((chat) => chat.id === chatId))
  }
  return botId
}

async function exerciseEntries(market, pluginId, restored) {
  const all = async () =>
    (await market('slots.list', { refresh: true })).entries.filter((e) => e.pluginId === pluginId)
  const entries = await all()
  assert.equal(entries.length, 6)
  const entry = (id) => entries.find((e) => e.id === id)
  assert.equal(entry('page').shown, !restored)
  assert.equal(entry('shortcut').shown, restored)
  assert.equal(entry('draft').shown, true)
  const set = async (id, shown) => {
    const key = entry(id).key
    const saved = await market('slots.show', { key, shown })
    assert.equal(saved.entries.find((e) => e.key === key).shown, shown)
  }
  await set('page', restored)
  await set('shortcut', !restored)
  await set('counter', false)
  await set('counter', true)
  const data = await market('views.data', { pluginId, viewId: 'activity' })
  assert.equal(data.ok, true)
  assert.equal(data.view.rows[0].title, 'Probe is running')
  const msg = await market('views.slotRun', {
    pluginId,
    entryId: 'shortcut',
    subject: { kind: 'window' },
  })
  assert.equal(msg.notice, 'shortcut')
  const draft = await market('views.slotRun', {
    pluginId,
    entryId: 'draft',
    subject: { kind: 'draft', text: 'chat\nhello 🦊' },
  })
  assert.equal(draft.replace, 'CHAT\nHELLO 🦊')
  const counters = await market('views.slotItems', { pluginId, entryId: 'counter', fresh: true })
  assert.equal(counters.items[0].text, 'Worker ready')
  const search = await market('views.slotSearch', { pluginId, entryId: 'find', query: 'probe' })
  assert.equal(search.rows[0].title, 'probe result')
  const output = await market('views.slotExport', {
    pluginId,
    entryId: 'upper',
    of: 'conversation',
    title: 'Chat',
    text: 'hello\nworld',
  })
  assert.equal(output.name, 'probe.txt')
  assert.equal(output.content[0].text, 'HELLO\nWORLD')
}

async function exerciseAdd(app, profile) {
  const root = join(profile, 'add-wizard')
  await mkdir(join(root, 'toolkit'), { recursive: true })
  const source = 'https://sample.invalid/mcp'
  await writeFile(
    join(root, 'toolkit', 'server.json'),
    JSON.stringify({
      name: 'demo/toolkit',
      version: '1.1.0',
      remotes: [{ type: 'streamable-http', url: source }],
    }),
  )
  const yaml = `format: 2
name: Draft plan
short_name: Plan
description: Create a short draft plan.
steps:
  - id: plan
    name: Plan
    mode: review
    output: document
    prompt: Write a short plan.
    next: done
`
  await writeFile(join(root, 'plan.yaml'), yaml)
  const inspection = await app.market('add.inspectLocal', { path: root })
  assert.equal(inspection.sourceKind, 'local')
  assert.deepEqual(inspection.items.map((row) => row.kind).sort(), ['mcp-server', 'workflow'])
  const server = inspection.items.find((row) => row.kind === 'mcp-server')
  const flow = inspection.items.find((row) => row.kind === 'workflow')
  assert.ok(server.valid && flow.valid)
  const paste = await app.market('add.prepareLocalMcp', { handle: server.handle })
  assert.equal(paste.pasteText, source)
  const installed = await app.market('add.installWorkflow', { handle: flow.handle })
  assert.ok(installed.id)
  const library = await app.call('workflows', { action: 'list' })
  assert.ok(
    library.workflows.some((item) => item.id === installed.id && item.name === 'Draft plan'),
  )
  await app.call('workflows', { action: 'remove', workflowId: installed.id, confirmed: true })
  const zip = new JSZip()
  for (const name of ['parity-first', 'parity-second']) {
    zip.file(
      name + '/SKILL.md',
      '---\nname: ' + name + '\ndescription: Zip import check\n---\n\n# Guide\n',
    )
  }
  const archive = join(profile, 'guides.zip')
  await writeFile(archive, await zip.generateAsync({ type: 'nodebuffer' }))
  const unpacked = await app.market('add.inspectLocal', { path: archive })
  assert.equal(unpacked.items.length, 2)
  assert.ok(
    unpacked.items.every(
      (item) => item.kind === 'skill' && item.valid && item.unpackedFromShort && item.localPath,
    ),
  )
  const fromZip = await app.market('skills.installLocal', {
    folders: unpacked.items.map((i) => i.localPath),
    agents: 'all',
    confirm: true,
  })
  assert.equal(fromZip.installedCount, 2)
  await app.market('add.releaseLocal')
  const imported = (await app.market('skills.state')).installed
  assert.equal(imported.length, 2)
  for (const item of imported)
    await app.market('skills.uninstall', { skillId: item.id, confirm: true })
}

async function exerciseMemory(bots, botId) {
  const original = {
    botId,
    title: '桌面约定',
    description: 'Local profile test',
    body: '打开工作区后先查看项目说明。',
  }
  const created = await bots('space.memorySave', original)
  assert.equal(created.created, true)
  const { id, updatedAt } = created.entry
  assert.ok(id)
  const listed = await bots('space.memoryList', { botId, query: '桌面约定' })
  assert.ok(listed.items.some((item) => item.id === id))
  const body = '更新过的内容。\nSecond line.'
  const edited = await bots('space.memorySave', {
    ...original,
    id,
    body,
    expectedUpdatedAt: updatedAt,
  })
  assert.equal(edited.created, false)
  assert.equal((await bots('space.memoryGet', { botId, id })).entry.body, body)
  return { id, body, updatedAt: edited.entry.updatedAt }
}

async function removeMemory(bots, botId, { id, body, updatedAt }) {
  assert.equal((await bots('space.memoryGet', { botId, id })).entry.body, body)
  await bots('space.memoryRemove', { botId, id, expectedUpdatedAt: updatedAt, confirmed: true })
  assert.ok(!(await bots('space.memoryList', { botId })).items.some((item) => item.id === id))
}

async function exerciseExtensionUpdates(app) {
  const current = await app.call('settings', { action: 'extensionStatus' })
  assert.equal(current.available, 0)
  assert.deepEqual(current.updates, [])
  const batch = await app.call('settings', { action: 'updateAllExtensions' })
  assert.deepEqual(batch.failedNames, [])
  assert.equal(batch.summary.available, 0)
}

async function exerciseSkill(market, profile) {
  const folder = join(profile, 'parity-guide')
  await mkdir(folder)
  await writeFile(
    join(folder, 'SKILL.md'),
    '---\nname: parity-guide\ndescription: A desktop installation probe\n---\n\n# 本地技能 🦊\n\nInspect the active project.\n',
  )
  const inspection = await market('skills.inspectLocal', { path: folder })
  assert.equal(inspection.readyCount, 1)
  const installed = await market('skills.installLocal', {
    folders: [folder],
    agents: 'all',
    confirm: true,
  })
  assert.equal(installed.installedCount, 1)
  const skillId = installed.skill.id
  assert.ok(skillId)
  const detail = await market('skills.detail', { kind: 'installed', id: skillId })
  assert.ok(detail.markdown.includes('本地技能 🦊'))
  await market('skills.setEnabled', { skillId, enabled: false })
  const restored = await market('skills.setEnabled', { skillId, enabled: true })
  assert.equal(restored.enabled, true)
  return skillId
}

async function removeSkill(market, skillId) {
  const get = async () =>
    (await market('skills.state')).installed.find((item) => item.id === skillId)
  assert.ok(await get())
  const { undoToken } = await market('skills.uninstall', { skillId, confirm: true })
  assert.equal(await get(), undefined)
  const { skill } = await market('skills.undoUninstall', { undoToken })
  assert.equal(skill.id, skillId)
  assert.ok(await get())
  await market('skills.uninstall', { skillId, confirm: true })
}

async function exerciseTheme(app, chosen) {
  const { manifest } = await app.call('settings', {
    action: 'themeState',
    icons: ['Settings01Icon'],
  })
  if (chosen) {
    assert.equal(manifest.chosen, chosen)
    const removed = await app.call('settings', {
      action: 'themeRemove',
      generation: manifest.generation,
      id: chosen,
      confirmed: true,
    })
    assert.equal(removed.manifest.chosen, 'kettu')
    return
  }
  const path = join(import.meta.dirname, '../../../src/shared/theme-fixtures/frosted-glass')
  const {
    items: [theme],
  } = await app.market('add.inspectLocal', { path })
  assert.equal(theme.kind, 'theme')
  assert.ok(theme.valid && theme.handle)
  const result = await app.market('add.installTheme', { handle: theme.handle, use: true })
  assert.equal(result.status, 'installed')
  const installed = await app.call('settings', { action: 'themeState', icons: ['Settings01Icon'] })
  assert.equal(installed.manifest.chosen, result.id)
  assert.equal(installed.manifest.name, 'Frosted Glass')
  assert.equal(installed.manifest.light.colors['bg-app'], 0xf7faffff)
  assert.notEqual(
    installed.manifest.dark.colors['bg-app'],
    installed.manifest.light.colors['bg-app'],
  )
  return installed.manifest.chosen
}

// The copyable stdio command must work outside both the repository and the runtime.
async function exerciseBridge(market, profile) {
  const { external: original, cli, cliSettings, canEditCli } = await market('externalMcpStatus')
  assert.ok(original?.bridgeCommand, 'The desktop did not locate the MCP bridge')
  const { bridgeCommand, bridgeArgs } = original
  const pos = bridgeArgs.indexOf('--data')
  assert.ok(pos >= 0 && bridgeArgs[pos + 1], 'A private desktop profile requires --data')
  const env = {
    ...process.env,
    NODE_PATH: undefined,
    NODE_OPTIONS: undefined,
    KETTU_MCP_URL: undefined,
    KETTU_MCP_TOKEN: undefined,
    KETTU_MCP_SESSION: undefined,
  }
  const options = { cwd: profile, windowsHide: true, timeout: 30000, env }
  assert.equal(canEditCli, true)
  assert.equal(cliSettings.enabled, false)
  assert.equal(cli?.command, bridgeCommand)
  assert.deepEqual(cli.args, ['agents', '--data', bridgeArgs[pos + 1]])
  const invoke = async (command) => {
    const { stdout } = await promisify(execFile)(
      cli.command,
      [...cli.args, command, '--json'],
      options,
    )
    return JSON.parse(stdout)
  }
  assert.equal((await invoke('status')).enabled, false)
  for (const enabled of [true, false]) {
    const changed = await market('updateCliAgents', { enabled })
    assert.equal(changed.cliSettings.enabled, enabled)
    assert.equal((await invoke('status')).enabled, enabled)
    if (enabled) assert.ok(await invoke('list'))
  }
  await market('updateExternalMcp', { enabled: true, httpEnabled: false })
  const bridge = spawn(bridgeCommand, bridgeArgs, { ...options, stdio: ['pipe', 'pipe', 'ignore'] })
  const closed = once(bridge, 'close')
  try {
    const lines = createInterface({ input: bridge.stdout })[Symbol.asyncIterator]()
    async function request(id, method, params) {
      bridge.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n')
      for (;;) {
        const { value, done } = await lines.next()
        if (done) throw new Error('The bridge closed during ' + method)
        const reply = JSON.parse(value)
        if (reply.id !== id) continue
        assert.ok(reply.result && !reply.error, 'Bridge failed at ' + method)
        return reply.result
      }
    }
    const init = await request(1, 'initialize', {
      protocolVersion: '2025-11-25',
      capabilities: {},
      clientInfo: { name: 'gpui-check', version: '1.0.0' },
    })
    assert.equal(init.serverInfo.name, 'kettu')
    bridge.stdin.write(
      JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n',
    )
    const { tools } = await request(2, 'tools/list', {})
    assert.ok(tools.some((tool) => tool.name === 'start_session'))
    assert.ok(!tools.some((tool) => tool.name === 'set_plan'))
  } finally {
    bridge.stdin.end()
    const [code] = await closed
    await market('updateExternalMcp', {
      enabled: original.enabled,
      httpEnabled: original.httpEnabled,
    })
    assert.equal(code, 0)
  }
}

async function exerciseMcp(market, profile) {
  const worker = join(profile, 'probe-server.mjs')
  await writeFile(
    worker,
    `import {createInterface} from 'node:readline'
for await (const line of createInterface({input:process.stdin})) {
  const {id,method,params}=JSON.parse(line)
  if (id===undefined) continue
  const result = method==='initialize'
    ? {protocolVersion:params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'probe',version:'1.0.0'}}
    : method==='tools/list'
      ? {tools:[{name:'echo',description:'Test toolkit',inputSchema:{type:'object'}}]}
      : {}
  console.log(JSON.stringify({jsonrpc:'2.0',id,result}))
}
`,
  )
  const text = JSON.stringify({
    mcpServers: { probe: { command: process.execPath, args: [worker] } },
  })
  const preview = await market('previewMcp', { text })
  assert.equal(preview.rows.length, 1)
  assert.equal(preview.rows[0].blocked, undefined)
  const added = await market('addMcp', { handle: preview.rows[0].handle, confirmed: true })
  assert.equal(added.rows.length, 1)
  const { serverId } = added.rows[0]
  assert.ok(serverId)
  const check = await market('checkMcpServer', { serverId })
  let status = check.status
  const deadline = Date.now() + 30000
  while (status.checkState === 'checking' && Date.now() < deadline) {
    await delay(250)
    status = (await market('detail', { kind: 'mcp', id: serverId })).detail.status
  }
  assert.equal(status.checkState, 'connected')
  for (const operation of ['disable', 'enable']) {
    const { rows } = await market('manualMcp')
    const row = rows.find((item) => item.serverId === serverId)
    const next = await market('manageMcp', { handle: row.handle, operation, confirmed: true })
    assert.equal(next.rows[0].on, operation === 'enable')
  }
  return serverId
}

async function removeMcp(market, serverId) {
  const { rows } = await market('manualMcp')
  assert.ok(rows.some((row) => row.on && row.serverId === serverId))
  const removed = await market('manageMcp', {
    handle: rows[0].handle,
    operation: 'remove',
    confirmed: true,
  })
  assert.equal(removed.rows.length, 0)
}

async function exerciseWorkspace(app) {
  const settings = (action, params = {}) => app.call('settings', { action, ...params })
  const { addedId: id } = await settings('hostWorkspaceCreate', {
    name: 'Studio',
    hostIds: ['this-computer', 'studio-node'],
  })
  assert.ok(id)
  const renamed = await settings('hostWorkspaceRename', { id, name: '工作站 🦊' })
  assert.equal(renamed.workspaces[0].name, '工作站 🦊')
  const next = await settings('hostWorkspaceToggleMember', {
    id,
    hostId: 'studio-node',
    included: false,
  })
  assert.deepEqual(next.workspaces[0].hostIds, ['this-computer'])
  const hostIds = ['studio-node', 'this-computer']
  const saved = await settings('hostWorkspaceSetMembers', { id, hostIds })
  assert.deepEqual(saved.workspaces[0].hostIds, hostIds)
  const filter = 'ws:' + id
  assert.deepEqual(await settings('hostFilter', { filter }), { action: 'hostFilter', filter })
  return { id, hostIds, filter }
}

async function checkWorkspaceRestart(app, { id, hostIds, filter }) {
  const settings = (action, params = {}) => app.call('settings', { action, ...params })
  const listing = await settings('hostWorkspaces')
  assert.equal(listing.workspaces[0].id, id)
  assert.equal(listing.workspaces[0].name, '工作站 🦊')
  assert.deepEqual(listing.workspaces[0].hostIds, hostIds)
  assert.equal((await settings('get')).hostFilter, filter)
  await settings('hostFilter', { filter: null })
  const removed = await settings('hostWorkspaceDelete', {
    id,
    confirmed: true,
    expectedRevision: listing.revision,
  })
  assert.equal(removed.removedId, id)
  assert.deepEqual(removed.workspaces, [])
  assert.equal((await settings('get')).hostFilter, undefined)
}

async function exercise(profile) {
  let app = await start(profile)
  try {
    const prefs = await app.call('settings', {
      action: 'patch',
      patch: { cloud: { enabled: false, marketplaceCatalog: true } },
    })
    assert.equal(prefs.cloud.enabled, false)
    assert.equal(prefs.cloud.marketplaceCatalog, true)
    await exerciseExtensionUpdates(app)
    await exerciseAdd(app, profile)
    await exerciseBridge(app.market, profile)
    const workspace = await exerciseWorkspace(app)
    const skillId = await exerciseSkill(app.market, profile)
    const themeId = await exerciseTheme(app)
    const serverId = await exerciseMcp(app.market, profile)
    await exerciseCatalog(app.market)
    const first = await install(app.market, { listingId: github })
    const second = await install(app.market, { listingId: telegram })
    assert.equal((await app.market('controls.get', { pluginId: second.pluginId })).state, 'ready')
    const botId = await exerciseBot(app.bots)
    const memory = await exerciseMemory(app.bots, botId)
    const project = join(profile, 'requested-project')
    await mkdir(project)
    const folder = await writePluginProbe(profile, project)
    const {
      items: [localPlugin],
    } = await app.market('add.inspectLocal', { path: folder })
    assert.equal(localPlugin.kind, 'agent-plugin')
    assert.ok(localPlugin.valid && localPlugin.localPath)
    const probe = await install(app.market, {
      source: { kind: 'local', path: localPlugin.localPath },
    })
    const { pluginId } = probe
    const run = async () => {
      const result = await app.market('controls.runAction', { pluginId, actionId: 'probe' })
      assert.equal(result.ok, true)
      assert.equal(result.message, 'PROBE')
    }
    await run()
    await exerciseEntries(app.market, pluginId, false)
    await app.addProject(pluginId, false)
    await app.addProject(pluginId, true)
    await app.market('setPluginEnabled', { pluginId, enabled: false })
    await assert.rejects(run(), /operation_restricted/)
    await app.market('setPluginEnabled', { pluginId, enabled: true })
    await run()
    await app.close()
    app = undefined
    app = await start(profile)
    await checkWorkspaceRestart(app, workspace)
    await run()
    await exerciseEntries(app.market, pluginId, true)
    await removeSkill(app.market, skillId)
    await removeMcp(app.market, serverId)
    await exerciseTheme(app, themeId)
    assert.equal(
      (await app.bots('list')).bots.find((item) => item.id === botId)?.name,
      'Desk helper',
    )
    await removeMemory(app.bots, botId, memory)
    await app.bots('delete', { botId, keepSessions: false })
    assert.equal((await app.bots('list')).bots.length, 0)
    const removed = await app.market('uninstallPlugin', {
      ...second,
      confirm: true,
      undoable: true,
    })
    assert.equal(removed.undoable, true)
    const restored = await app.market('restorePlugin', { pluginId: second.pluginId })
    assert.equal(restored.plugin.enabled, true)
    for (const item of [probe, first, second])
      await app.market('uninstallPlugin', { ...item, confirm: true })
    assert.equal((await app.market('overview')).plugins.installed.length, 0)
  } finally {
    await app?.close()
  }
}
const profile = await mkdtemp(join(tmpdir(), 'gpui-market-online-'))
try {
  await exercise(profile)
  console.log(
    'Catalog, updates, Add, workflow, plugin worker, ZIP skills, MCP, themes, Bot channels and memory, project decisions, workspaces and restart checks passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true, maxRetries: 5 })
}
