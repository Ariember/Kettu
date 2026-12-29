// Use a disposable home. No user directory, browser, CLI or real profile is touched.
import assert from 'node:assert/strict'
import console from 'node:console'
import {
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rename,
  rm,
  stat,
  symlink,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'
import { runnerImport } from 'vite'

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}
const {
  module: { LiveAgentFolders, registerExistingAgentFolder },
} = await runnerImport(path.join(import.meta.dirname, 'live-agent-folders.ts'), options)
const {
  module: { TRASH_FAILED, TRASH_TIMED_OUT },
} = await runnerImport(path.join(import.meta.dirname, 'live-file-actions.ts'), options)
const home = await realpath(await mkdtemp(join(tmpdir(), 'gpui-agent-folders-')))
const existing = join(home, 'selected')
const defaultConfig = join(home, '.gemini', 'config')
const localConfig = join(existing, '.gemini', 'config')
const statuses = ['codex', 'antigravity', 'zcode', 'kiro', 'trae'].map((id) => ({
  id,
  harnessId: id,
  isolation: { supported: true },
}))
const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)
let files = structuredClone(DEFAULT_SETTINGS)
let rejectWrite = false
let token = false
const settings = {
  snapshot: () => files,
  async changeAgentFolders(update) {
    await update(files, async (next) => {
      if (rejectWrite) throw new Error('test write failed')
      files = next
    })
  },
}
const port = {
  async request(name) {
    if (name === 'agents.list') return statuses
    if (name === 'agents.probeAgyFolder')
      return { usable: token, email: token ? 'work@example.invalid' : null, token: 'never-forward' }
    assert.fail('unexpected agent invocation')
  },
}
const service = new LiveAgentFolders(port, settings, home)
const pick = (path, harnessId = 'antigravity') =>
  service.pick({ action: 'agentPickFolder', path, harnessId })
const add = (name, harnessId, extra = {}) =>
  service.add({ action: 'agentAdd', mode: 'new', name, harnessId, ...extra })
const change = (agentId, shared) =>
  service.share({ action: 'agentSetSharedConfig', agentId, shared })
try {
  await mkdir(existing)
  await mkdir(join(home, '.codex'))
  await assert.rejects(pick(home))
  await assert.rejects(pick(join(home, '.codex'), 'codex'))
  await assert.rejects(pick('relative', 'trae'), { code: 'invalid_request' })
  await assert.rejects(add('Work', 'codex', { folder: existing }), { code: 'invalid_request' })
  const first = await pick(existing)
  assert.deepEqual(first.probe, { usable: false, email: null })
  assert(!JSON.stringify(first).includes(existing))
  await assert.rejects(add('Work', 'codex', { folderKey: first.key }), {
    code: 'operation_restricted',
  })
  await rename(existing, join(home, 'replaced'))
  await mkdir(existing)
  await assert.rejects(add('Work', 'antigravity', { folderKey: first.key }), { code: 'conflict' })
  await mkdir(localConfig, { recursive: true })
  await writeFile(join(localConfig, 'keep.txt'), 'local')
  await mkdir(defaultConfig, { recursive: true })
  await writeFile(join(defaultConfig, 'keep.txt'), 'shared')
  token = true
  const chosen = await pick(existing)
  await assert.rejects(
    add('Work', 'antigravity', { folderKey: chosen.key, proxy: { mode: 'custom', url: 'bad' } }),
    { code: 'invalid_request' },
  )
  assert.equal(files.addedAgents.length, 0)
  const added = await add('Work', 'antigravity', {
    folderKey: chosen.key,
    color: 'teal',
    proxy: { mode: 'direct' },
  })
  assert.deepEqual(files.agentProxies[added.agentId], { mode: 'direct' })
  assert.deepEqual(added, { agentId: 'antigravity~work', login: false })
  assert.equal(files.addedAgents[0].created, false)
  assert.equal(files.addedAgents[0].configDir, existing)
  assert.equal(files.addedAgents[0].color, 'teal')
  await assert.rejects(pick(existing, 'trae'))
  await assert.rejects(add('Copy', 'antigravity', { folderKey: chosen.key }), {
    code: 'operation_restricted',
  })
  rejectWrite = true
  await assert.rejects(change(added.agentId, true))
  assert.equal(await readFile(join(localConfig, 'keep.txt'), 'utf8'), 'local')
  assert(!files.addedAgents[0].sharedConfig)
  rejectWrite = false
  await change(added.agentId, true)
  assert.equal(files.addedAgents[0].sharedConfig, true)
  assert.equal(await readFile(join(localConfig, 'keep.txt'), 'utf8'), 'shared')
  rejectWrite = true
  await assert.rejects(change(added.agentId, false))
  assert.equal(await readFile(join(localConfig, 'keep.txt'), 'utf8'), 'shared')
  rejectWrite = false
  await change(added.agentId, false)
  assert(!(await lstat(localConfig)).isSymbolicLink())
  assert.equal(await readFile(join(defaultConfig, 'keep.txt'), 'utf8'), 'shared')
  const isolated = await add('Side', 'antigravity', { sharedConfig: true })
  assert(isolated.login)
  assert.equal(files.addedAgents[1].created, true)
  assert.equal(files.addedAgents[1].sharedConfig, true)
  const zcode = await add('Code', 'zcode')
  const secret = join(home, '.kettu', 'agents', zcode.agentId, '.zcode', 'v2', 'credential-secret')
  assert((await stat(secret)).size > 16)
  await assert.rejects(change(zcode.agentId, true), { code: 'invalid_request' })
  const linked = join(home, 'linked')
  await mkdir(linked)
  await symlink(join(home, '.gemini'), join(linked, '.gemini'), 'junction')
  await assert.rejects(pick(linked), { code: 'operation_restricted' })
  statuses.find((s) => s.id === 'antigravity').isolation.supported = false
  await assert.rejects(add('Unsupported', 'antigravity'), { code: 'agent_unavailable' })
  assert.equal(files.addedAgents.length, 3)

  // Reusable host settingsCall kind:'addAgent' helper registers existing isolated folders read-only.
  const externalAgy = join(home, 'external-agy')
  await mkdir(externalAgy)
  const registeredId = await registerExistingAgentFolder(
    settings,
    { harnessId: 'antigravity', name: 'External Agy', configDir: externalAgy },
    { homeDir: home },
  )
  assert.equal(registeredId, 'antigravity~external-agy')
  const regEntry = files.addedAgents.find((a) => a.id === registeredId)
  assert.ok(regEntry)
  assert.equal(regEntry.created, false)
  assert.equal(regEntry.configDir, externalAgy)
  // readOnlyExisting:true must not create .gemini/antigravity-cli inside the existing directory.
  await assert.rejects(lstat(join(externalAgy, '.gemini')), { code: 'ENOENT' })
  // Rejects duplicate folder, symlinked isolation dir, default dir, and invalid harness.
  await assert.rejects(service.registerExisting('antigravity', 'Dup', externalAgy))
  await assert.rejects(
    registerExistingAgentFolder(
      settings,
      { harnessId: 'antigravity', name: 'Bad Link', configDir: linked },
      { homeDir: home },
    ),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    registerExistingAgentFolder(
      settings,
      { harnessId: 'codex', name: 'Default Codex', configDir: join(home, '.codex') },
      { homeDir: home },
    ),
  )
  await assert.rejects(
    registerExistingAgentFolder(
      settings,
      { harnessId: 'fake-agent', name: 'Unsupported', configDir: externalAgy },
      { homeDir: home },
    ),
    { code: 'invalid_request' },
  )
  const events = []
  let failPrepare = false
  let trashResult = TRASH_FAILED
  const bin = join(home, 'recycle-bin')
  await mkdir(bin)
  const remover = new LiveAgentFolders(port, settings, home, {
    platform: 'win32',
    trashRetryDelaysMs: [0, 0],
    async prepareAgentRemove(agentId, release) {
      events.push([release ? 'release' : 'prepare', agentId])
      if (!release && failPrepare) throw new Error('test stop failed')
    },
    async trash(folder) {
      events.push(['trash', folder])
      assert.equal(path.dirname(folder), join(home, '.kettu', 'agents'))
      assert.ok(files.addedAgents.some((a) => a.created && a.configDir === folder))
      if (path.basename(folder) === isolated.agentId) {
        await assert.rejects(lstat(join(folder, '.gemini', 'config')), { code: 'ENOENT' })
      }
      if (trashResult) return trashResult
      await rename(folder, join(bin, path.basename(folder)))
      return null
    },
  })
  const remove = (agentId, extra = {}) =>
    remover.remove(agentId, { action: 'agentRemove', agentId, ...extra })
  const recycle = { trashFolder: true }
  const permanent = { trashFolder: true, permanent: true }
  const registered = (id) => files.addedAgents.some((a) => a.id === id)
  const managed = (id) => join(home, '.kettu', 'agents', id)
  await assert.rejects(remove(registeredId, recycle), { code: 'operation_restricted' })
  await assert.rejects(remove(added.agentId, permanent), { code: 'operation_restricted' })
  assert(registered(registeredId))
  await remove(registeredId)
  assert(!registered(registeredId))
  assert((await lstat(externalAgy)).isDirectory())
  await assert.rejects(remove(zcode.agentId, { permanent: true }), { code: 'invalid_request' })
  await assert.rejects(remove(zcode.agentId, { trashFolder: false }), { code: 'invalid_request' })
  await assert.rejects(remove(zcode.agentId, { ...recycle, path: existing }), {
    code: 'unexpected_field',
  })
  await assert.rejects(remove(zcode.agentId, permanent), { code: 'operation_restricted' })
  await assert.rejects(remove(zcode.agentId, { agentId: isolated.agentId }), {
    code: 'invalid_request',
  })
  assert.deepEqual(events, [])
  await remove(zcode.agentId)
  assert(!registered(zcode.agentId))
  assert((await stat(secret)).size > 16)

  // All failed attempts must leave the agent and its shared link usable.
  const config = join(managed(isolated.agentId), '.gemini', 'config')
  await assert.rejects(remove(isolated.agentId, recycle), { code: 'agent_trash_failed' })
  assert.deepEqual(
    events.map(([op]) => op),
    ['prepare', 'trash', 'trash', 'trash', 'release'],
  )
  assert(registered(isolated.agentId))
  assert.equal(await readFile(join(config, 'keep.txt'), 'utf8'), 'shared')
  assert((await lstat(config)).isSymbolicLink())
  await remove(isolated.agentId, permanent)
  assert(!registered(isolated.agentId))
  await assert.rejects(lstat(managed(isolated.agentId)), { code: 'ENOENT' })
  assert.equal(await readFile(join(defaultConfig, 'keep.txt'), 'utf8'), 'shared')
  assert.deepEqual(
    events.map(([op]) => op),
    ['prepare', 'trash', 'trash', 'trash', 'release', 'prepare'],
  )

  // Neither a forged managed marker nor a nested account may expand the deletion boundary.
  const { agentId: parent } = await add('Parent', 'codex')
  const parentEntry = files.addedAgents.find((agent) => agent.id === parent)
  parentEntry.configDir = externalAgy
  await assert.rejects(remove(parent, recycle), { code: 'operation_restricted' })
  assert((await lstat(externalAgy)).isDirectory())
  parentEntry.configDir = managed(parent)
  const nestedPath = join(managed(parent), 'picked')
  await mkdir(nestedPath)
  const nested = await service.registerExisting('trae', 'Nested', nestedPath)
  await assert.rejects(remove(parent, recycle), { code: 'operation_restricted' })
  assert(registered(parent))
  assert(registered(nested))
  await remove(nested)
  await remove(parent)
  assert((await lstat(nestedPath)).isDirectory())

  const { agentId: normal } = await add('Normal', 'codex')
  const marker = join(managed(normal), 'marker')
  await writeFile(marker, 'keep')
  events.length = 0
  failPrepare = true
  await assert.rejects(remove(normal, recycle), /test stop failed/)
  failPrepare = false
  await assert.rejects(remove(normal, permanent), { code: 'operation_restricted' })
  assert.deepEqual(
    events.map(([op]) => op),
    ['prepare', 'release'],
  )
  trashResult = TRASH_TIMED_OUT
  await assert.rejects(remove(normal, recycle), { code: 'request_failed' })
  await assert.rejects(remove(normal, permanent), { code: 'operation_restricted' })
  assert(registered(normal))
  assert.equal(await readFile(marker, 'utf8'), 'keep')
  trashResult = null
  await remove(normal, recycle)
  assert(!registered(normal))
  await assert.rejects(lstat(managed(normal)), { code: 'ENOENT' })
  assert.equal(await readFile(join(bin, normal, 'marker'), 'utf8'), 'keep')

  // A replacement at the same path is outside the original confirmation.
  const { agentId: replaced } = await add('Replace', 'codex')
  trashResult = TRASH_FAILED
  await assert.rejects(remove(replaced, recycle), { code: 'agent_trash_failed' })
  await rename(managed(replaced), join(home, 'old-managed'))
  await mkdir(managed(replaced))
  await writeFile(join(managed(replaced), 'new'), 'replacement')
  await assert.rejects(remove(replaced, permanent), { code: 'operation_restricted' })
  assert.equal(await readFile(join(managed(replaced), 'new'), 'utf8'), 'replacement')
  assert(registered(replaced))
  await rename(managed(replaced), join(home, 'new-managed'))
  await writeFile(join(existing, 'outside-marker'), 'outside')
  await symlink(existing, managed(replaced), 'junction')
  await assert.rejects(remove(replaced, recycle), { code: 'operation_restricted' })
  assert((await lstat(managed(replaced))).isSymbolicLink())
  assert.equal(await readFile(join(existing, 'outside-marker'), 'utf8'), 'outside')
  await remove(replaced)

  const { agentId: rejected } = await add('Rejected', 'codex')
  trashResult = null
  rejectWrite = true
  await assert.rejects(remove(rejected, recycle), /test write failed/)
  rejectWrite = false
  assert(registered(rejected))
  assert.deepEqual(events.at(-1), ['release', rejected])
  await assert.rejects(remove(rejected, permanent), { code: 'operation_restricted' })
  await remove(rejected, recycle)
  assert(!registered(rejected))
  assert((await lstat(join(bin, rejected))).isDirectory())

  console.log('Agent folder isolation, rollback, recycle and explicit permanent removal passed.')
} finally {
  await rm(home, { recursive: true, force: true })
}
