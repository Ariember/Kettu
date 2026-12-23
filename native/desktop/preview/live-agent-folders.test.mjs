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
  console.log('Agent folder picks, isolation checks, write rollback and shared settings passed.')
} finally {
  await rm(home, { recursive: true, force: true })
}
