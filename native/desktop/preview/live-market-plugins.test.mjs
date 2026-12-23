// Run alone with `node native/desktop/preview/live-market-plugins.test.mjs`.
// Verifies MarketPluginLifecycle across upstream plugin-contract.ts semantics (sources, discovery,
// local folder & .zip archives, recall consent, required dependencies, undoable uninstall/restore,
// permission/server mapping, and zero secret/token leaks) plus real PluginsService end-to-end flows.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'

const HOST_TOKEN_MAIN = '11111111-2222-4333-8444-555555555555'
const HOST_TOKEN_REQ = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee'
const HOST_TOKEN_ALT = '22222222-3333-4444-8555-666666666666'
const SECRET_CANARY = 'sk-plugin-canary-99887766'
const BEARER_CANARY = 'Bearer secret-plugin-bearer-5544'
const EMAIL_CANARY = 'owner-secret@corp.invalid'
const PRIVATE_URL_CANARY = 'https://internal.corp.invalid/api?token=secret123'
const PRIVATE_PATH_CANARY = '/Users/private-secret/plugins/dev'

function assertNoCanaries(value, label) {
  const text = JSON.stringify(value)
  for (const [name, canary] of [
    ['HOST_TOKEN_MAIN', HOST_TOKEN_MAIN],
    ['HOST_TOKEN_REQ', HOST_TOKEN_REQ],
    ['HOST_TOKEN_ALT', HOST_TOKEN_ALT],
    ['SECRET_CANARY', SECRET_CANARY],
    ['BEARER_CANARY', BEARER_CANARY],
    ['EMAIL_CANARY', EMAIL_CANARY],
    ['PRIVATE_URL_CANARY', PRIVATE_URL_CANARY],
    ['PRIVATE_PATH_CANARY', PRIVATE_PATH_CANARY],
  ]) {
    assert.equal(text.includes(canary), false, `${label} leaked ${name}`)
  }
}

// Minimal valid stored-mode ZIP writer for real .zip archive tests (no external deps).
const CRC_TABLE = (() => {
  const table = new Uint32Array(256)
  for (let i = 0; i < 256; i++) {
    let c = i
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    table[i] = c >>> 0
  }
  return table
})()

function crc32(buf) {
  let c = 0xffffffff
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8)
  }
  return (c ^ 0xffffffff) >>> 0
}

function buildStoredZip(entries) {
  const locals = []
  const centrals = []
  let offset = 0
  for (const [name, raw] of Object.entries(entries)) {
    const nameBuf = Buffer.from(name, 'utf8')
    const dataBuf = Buffer.isBuffer(raw) ? raw : Buffer.from(raw, 'utf8')
    const crc = crc32(dataBuf)

    const local = Buffer.alloc(30 + nameBuf.length)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt16LE(0x0800, 6)
    local.writeUInt16LE(0, 8)
    local.writeUInt16LE(0, 10)
    local.writeUInt16LE(0, 12)
    local.writeUInt32LE(crc, 14)
    local.writeUInt32LE(dataBuf.length, 18)
    local.writeUInt32LE(dataBuf.length, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    local.writeUInt16LE(0, 28)
    nameBuf.copy(local, 30)
    locals.push(local, dataBuf)

    const central = Buffer.alloc(46 + nameBuf.length)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE(20, 4)
    central.writeUInt16LE(20, 6)
    central.writeUInt16LE(0x0800, 8)
    central.writeUInt16LE(0, 10)
    central.writeUInt16LE(0, 12)
    central.writeUInt16LE(0, 14)
    central.writeUInt32LE(crc, 16)
    central.writeUInt32LE(dataBuf.length, 20)
    central.writeUInt32LE(dataBuf.length, 24)
    central.writeUInt16LE(nameBuf.length, 28)
    central.writeUInt16LE(0, 30)
    central.writeUInt16LE(0, 32)
    central.writeUInt16LE(0, 34)
    central.writeUInt16LE(0, 36)
    central.writeUInt32LE(0, 38)
    central.writeUInt32LE(offset, 42)
    nameBuf.copy(central, 46)
    centrals.push(central)

    offset += local.length + dataBuf.length
  }

  const centralDir = Buffer.concat(centrals)
  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(0x06054b50, 0)
  eocd.writeUInt16LE(0, 4)
  eocd.writeUInt16LE(0, 6)
  eocd.writeUInt16LE(centrals.length, 8)
  eocd.writeUInt16LE(centrals.length, 10)
  eocd.writeUInt32LE(centralDir.length, 12)
  eocd.writeUInt32LE(offset, 16)
  eocd.writeUInt16LE(0, 20)
  return Buffer.concat([...locals, centralDir, eocd])
}

function makeHelpers(knownPluginsRef) {
  return {
    sanitizeText(value, maxLen) {
      if (typeof value !== 'string') return ''
      let clean = value
        // eslint-disable-next-line no-control-regex
        .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
        .replace(/[a-z][a-z0-9+.-]*:\/\/\S+/gi, '[link]')
        .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '[redacted]')
        .replace(/\s+/g, ' ')
        .trim()
      if (clean.length > maxLen) clean = clean.slice(0, maxLen - 1).trimEnd() + '…'
      return clean
    },
    safeTokenLabel(value, maxLen = 80) {
      if (typeof value !== 'string') return null
      const trimmed = value.trim()
      if (!trimmed || trimmed.length > maxLen) return null
      if (/[\p{Cc}\ud800-\udfff]/u.test(trimmed) || trimmed.includes('://')) return null
      return trimmed
    },
    projectInstalledPlugin(plugin) {
      if (!plugin || typeof plugin.id !== 'string') return null
      return {
        id: plugin.id,
        name: plugin.contents?.name ?? plugin.id,
        version: plugin.contents?.version ?? null,
        enabled: plugin.enabled === true,
        sourceKind: plugin.source?.kind ?? 'local',
        development: plugin.development === true,
      }
    },
    setKnownPlugins(ids) {
      knownPluginsRef.ids = [...ids]
    },
  }
}

async function verifyContractAndMocks(mod) {
  const {
    MarketPluginLifecycle,
    isPlanHandle,
    isCandidateHandle,
    isSafeRecallId,
    isSafeOptionalVersion,
    normalizeGithubPluginUrl,
    isSafeLocalPluginPath,
  } = mod

  // 1. Validator coverage.
  assert.equal(normalizeGithubPluginUrl('acme/review-kit'), 'https://github.com/acme/review-kit')
  assert.equal(
    normalizeGithubPluginUrl('acme/review-kit.git'),
    'https://github.com/acme/review-kit',
  )
  assert.equal(
    normalizeGithubPluginUrl('https://github.com/acme/review-kit/tree/main/plugins/alpha'),
    'https://github.com/acme/review-kit/tree/main/plugins/alpha',
  )
  assert.equal(normalizeGithubPluginUrl('http://github.com/acme/repo'), null)
  assert.equal(normalizeGithubPluginUrl('https://github.com/acme/repo?foo=bar'), null)
  assert.equal(normalizeGithubPluginUrl('https://user:pass@github.com/acme/repo'), null)
  assert.equal(normalizeGithubPluginUrl('https://gitlab.com/acme/repo'), null)
  assert.equal(normalizeGithubPluginUrl('https://github.com/acme/repo/tree/main/../evil'), null)
  assert.equal(isSafeLocalPluginPath('relative/plugin'), false)
  assert.equal(isSafeLocalPluginPath('/abs/plugin', 'darwin'), true)
  assert.equal(isSafeLocalPluginPath('C:\\plugins\\demo', 'win32'), true)
  assert.equal(isSafeLocalPluginPath('/abs/bad\0path', 'darwin'), false)
  assert.equal(isPlanHandle('plan_' + 'a'.repeat(32)), true)
  assert.equal(isPlanHandle(HOST_TOKEN_MAIN), false)
  assert.equal(isCandidateHandle('cand_' + 'f'.repeat(32)), true)
  assert.equal(isSafeRecallId('recall-2026-01'), true)
  assert.equal(isSafeRecallId('bad id'), false)
  assert.equal(isSafeOptionalVersion(null), true)
  assert.equal(isSafeOptionalVersion('1.2.3'), true)

  // 2. Upstream contract mock: recall, requires, program, permissions, servers, undoable uninstall/restore.
  let cloudEnabled = true
  let locale = 'zh-CN'
  let nextPlanFactory = null
  let installed = []
  let trashed = new Map()
  const calls = []
  const emitted = []
  const known = { ids: [] }
  let failRestore = false
  let failListAfterRestore = false

  const mainPluginId = 'p111111111111'
  const depPluginId = 'p222222222222'
  const ghPluginId = 'p333333333333'
  const localPluginId = 'p444444444444'

  const makeInstalledRecord = (id, name, version, source) => ({
    id,
    source,
    development: source.kind === 'local',
    enabled: true,
    installedAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000,
    revision: source.kind === 'local' ? null : 'rev1',
    origin: source.kind === 'kettu' ? `@kettu-labs/${name}` : null,
    contents: {
      name,
      title: name,
      description: '',
      version,
      author: null,
      homepage: null,
      repository: null,
      license: 'MIT',
      titles: {},
      descriptions: {},
      kettu: null,
      icon: null,
      skills: [],
      servers: [],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: null,
      permissions: [],
      events: [],
      settings: [],
      tools: [],
      views: [],
      mentions: [],
      links: [],
      hooks: false,
      warnings: [],
    },
    kept: { skills: [], servers: [], workflows: [] },
    previous: null,
    held: null,
    availableUpdate: null,
    updateError: null,
  })

  const ctx = {
    profile: os.tmpdir(),
    locale: () => locale,
    cloud: () => cloudEnabled,
    emit(id, data) {
      assertNoCanaries(data, 'emitted')
      emitted.push({ id, data })
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'market.inspectGithub':
            return {
              owner: 'acme',
              repo: 'kettu-suite',
              ref: 'main',
              commit: 'a'.repeat(40),
              rootPath: '',
              canonicalUrl: 'https://github.com/acme/kettu-suite',
              items: [
                {
                  key: 'agent-plugin:plugins/alpha',
                  kind: 'agent-plugin',
                  name: `Alpha Plugin ${EMAIL_CANARY}`,
                  slug: 'alpha-plugin',
                  version: '1.4.0',
                  description: `Connects to ${PRIVATE_URL_CANARY}`,
                  subpath: 'plugins/alpha',
                  githubUrl: 'https://github.com/acme/kettu-suite/tree/main/plugins/alpha',
                  summary: { script: true, tools: 2, views: 1, permissions: ['tools'] },
                  valid: true,
                },
                {
                  key: 'theme:themes/dark',
                  kind: 'theme',
                  name: 'Dark Theme',
                  version: '1.0.0',
                  description: 'Ignored non-plugin',
                  subpath: 'themes/dark',
                  valid: true,
                },
                {
                  key: 'agent-plugin:plugins/broken',
                  kind: 'agent-plugin',
                  name: 'Broken',
                  version: null,
                  description: null,
                  subpath: 'plugins/broken',
                  valid: false,
                  problem: `Invalid manifest near ${PRIVATE_URL_CANARY}`,
                },
              ],
            }
          case 'market.inspectLocal':
            return {
              path: params.path,
              isFile: params.path.endsWith('.zip'),
              items: [
                {
                  key: 'agent-plugin:',
                  kind: 'agent-plugin',
                  name: 'Local Bundle',
                  slug: 'local-bundle',
                  version: null,
                  description: 'Local folder plugin',
                  subpath: '',
                  localPath: params.path,
                  isFile: params.path.endsWith('.zip'),
                  summary: { script: false, tools: 0, views: 0, permissions: [] },
                  valid: true,
                },
              ],
            }
          case 'plugins.inspect':
            return nextPlanFactory(params.source)
          case 'plugins.discard':
            return
          case 'plugins.install': {
            if (params.token === HOST_TOKEN_MAIN) {
              const mainRec = makeInstalledRecord(mainPluginId, 'suite-main', '2.0.0', {
                kind: 'kettu',
                id: 'plugaaaaaa',
              })
              installed = [...installed.filter((p) => p.id !== mainPluginId), mainRec]
              if (Array.isArray(params.required) && params.required.includes(HOST_TOKEN_REQ)) {
                const depRec = makeInstalledRecord(depPluginId, 'suite-dep', '1.1.0', {
                  kind: 'kettu',
                  id: 'depbbbbbbb',
                })
                installed = [...installed.filter((p) => p.id !== depPluginId), depRec]
              }
              return mainRec
            }
            if (params.token === HOST_TOKEN_ALT) {
              const rec = makeInstalledRecord(ghPluginId, 'alpha-plugin', '1.4.0', {
                kind: 'github',
                url: 'https://github.com/acme/kettu-suite/tree/main/plugins/alpha',
              })
              installed = [...installed.filter((p) => p.id !== ghPluginId), rec]
              return rec
            }
            const locRec = makeInstalledRecord(localPluginId, 'dev-no-ver', null, {
              kind: 'local',
              path: path.resolve(os.tmpdir(), 'dev-no-ver'),
            })
            installed = [...installed.filter((p) => p.id !== localPluginId), locRec]
            return locRec
          }
          case 'plugins.list':
            if (failListAfterRestore) throw new Error(`list failed ${SECRET_CANARY}`)
            return { plugins: installed.map((p) => ({ ...p })) }
          case 'plugins.uninstall': {
            const existing = installed.find((p) => p.id === params.pluginId)
            assert.ok(existing)
            if (params.undoable === true) trashed.set(params.pluginId, existing)
            else trashed.delete(params.pluginId)
            installed = installed.filter((p) => p.id !== params.pluginId)
            return
          }
          case 'plugins.restore': {
            if (failRestore) {
              const err = new Error(`restore failed ${SECRET_CANARY}`)
              err.code = 'conflict'
              throw err
            }
            const saved = trashed.get(params.pluginId)
            assert.ok(saved)
            trashed.delete(params.pluginId)
            installed = [...installed, saved]
            return saved
          }
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const lifecycle = new MarketPluginLifecycle(ctx, makeHelpers(known))

  // 2a. GitHub discovery + candidate inspect + install offline (cloud=false!).
  cloudEnabled = false
  const ghDiscovery = await lifecycle.discoverGithubPlugins('acme/kettu-suite')
  assertNoCanaries(ghDiscovery, 'github discovery')
  assert.equal(ghDiscovery.sourceKind, 'github')
  assert.equal(ghDiscovery.candidates.length, 2)
  assert.equal(ghDiscovery.candidates[0].valid, true)
  assert.match(ghDiscovery.candidates[0].handle, /^cand_[0-9a-f]{32}$/)
  assert.equal(ghDiscovery.candidates[1].valid, false)
  assert.equal(ghDiscovery.candidates[1].handle, null)

  nextPlanFactory = (source) => ({
    token: HOST_TOKEN_ALT,
    source,
    replaces: null,
    blocked: null,
    skipped: [],
    contents: {
      name: 'alpha-plugin',
      title: 'Alpha Plugin',
      description: 'GitHub plugin with loopback & stdio MCP',
      version: '1.4.0',
      author: 'Acme',
      homepage: null,
      repository: null,
      license: 'Apache-2.0',
      titles: {},
      descriptions: {},
      kettu: null,
      icon: null,
      skills: [{ name: 'alpha-skill', description: 'Skill', path: 'skills/alpha-skill' }],
      servers: [
        {
          name: 'local-runner',
          type: 'stdio',
          runs: `npx -y @acme/mcp --token=${SECRET_CANARY} ${BEARER_CANARY}`,
        },
        { name: 'loopback-http', type: 'streamable-http', runs: 'http://127.0.0.1:8787/mcp' },
        { name: 'loopback-v6', type: 'sse', runs: 'http://[::1]:3000/sse' },
        { name: 'loopback-name', type: 'streamable-http', runs: 'http://localhost:4000/mcp' },
      ],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: { entry: 'index.js', api: 1 },
      // Unsorted mix including process.run, high, caution, normal, network wildcard, and a future perm
      permissions: [
        'sessions.content',
        'prompt.attach',
        'tools',
        'network:*.acme.example',
        'process.run',
        'future.capability',
      ],
      events: ['session.started', 'native.message'],
      settings: [],
      allSettings: [{ key: 'workspace', type: 'folder', title: 'Workspace' }],
      tools: [],
      views: [],
      slots: [{ slot: 'editor.footer', id: 'status', title: 'Status Bar' }],
      provides: [{ name: 'searchTickets' }],
      quotaSource: { id: 'acme-quota', title: { en: 'Acme Quota', 'zh-CN': 'Acme 额度' } },
      mentions: [],
      links: [],
      hooks: false,
      warnings: [],
    },
  })

  const ghPreview = await lifecycle.inspectPlugin({
    kind: 'candidate',
    handle: ghDiscovery.candidates[0].handle,
  })
  assertNoCanaries(ghPreview, 'github candidate preview')
  assert.equal(ghPreview.installable, true)
  assert.equal(ghPreview.sourceKind, 'github')
  assert.equal(ghPreview.servers.length, 4)
  assert.equal(ghPreview.servers[0].serverType, 'stdio')
  assert.equal(ghPreview.servers[0].risk, 'high')
  assert.ok(ghPreview.servers[0].command.includes('[redacted]'))
  assert.equal(ghPreview.servers[1].host, '127.0.0.1:8787')
  assert.equal(ghPreview.servers[2].host, '[::1]:3000')
  assert.equal(ghPreview.servers[3].host, 'localhost:4000')

  // Verify upstream permission ordering: process.run first, then normal, caution, high.
  assert.equal(ghPreview.permissions[0].permission, 'process.run')
  assert.equal(ghPreview.permissions[0].risk, 'high')
  const restRisks = ghPreview.permissions.slice(1).map((p) => p.risk)
  assert.deepEqual(restRisks, ['normal', 'normal', 'caution', 'high', 'high'])
  const futurePerm = ghPreview.permissions.find((p) => p.permission === 'future.capability')
  assert.equal(futurePerm.unknown, true)
  assert.equal(futurePerm.risk, 'high')
  const netPerm = ghPreview.permissions.find((p) => p.permission === 'network:*.acme.example')
  assert.equal(netPerm.isNetwork, true)
  assert.equal(netPerm.domain, '*.acme.example')
  assert.equal(netPerm.nameKey, 'plugin.permission.networkSubdomains.name')
  assert.ok(ghPreview.adds.some((g) => g.label === 'slots'))
  assert.ok(ghPreview.adds.some((g) => g.label === 'provides'))
  assert.ok(ghPreview.adds.some((g) => g.label === 'quotaSource' && g.items[0] === 'Acme 额度'))
  assert.ok(ghPreview.adds.some((g) => g.label === 'settings' && g.items[0] === 'Workspace'))

  // Install GitHub plugin while cloud is OFF!
  calls.length = 0
  const ghInstalled = await lifecycle.installPlugin(ghPreview.handle)
  assertNoCanaries(ghInstalled, 'github install result')
  assert.equal(ghInstalled.plugin.id, ghPluginId)
  assert.deepEqual(calls.find(([m]) => m === 'plugins.install')[1], { token: HOST_TOKEN_ALT })

  // Local folder plugin with version === null works offline too!
  const fakeLocalDir = path.resolve(os.tmpdir(), 'dev-no-ver')
  nextPlanFactory = (source) => ({
    token: '33333333-4444-4555-8666-777777777777',
    source,
    replaces: null,
    blocked: null,
    skipped: [],
    contents: {
      name: 'dev-no-ver',
      title: 'Dev Plugin',
      description: 'Versionless dev plugin',
      version: null,
      author: 'Local Author',
      homepage: null,
      repository: null,
      license: null,
      titles: {},
      descriptions: {},
      kettu: null,
      icon: null,
      skills: [],
      servers: [],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: null,
      permissions: [],
      events: [],
      settings: [],
      tools: [],
      views: [],
      mentions: [],
      links: [],
      hooks: false,
      warnings: [],
    },
  })
  const devPreview = await lifecycle.inspectPlugin({ kind: 'local', path: fakeLocalDir })
  assert.equal(devPreview.installable, true)
  assert.equal(devPreview.version, '')
  assert.equal(devPreview.development, true)
  const devInstalled = await lifecycle.installPlugin(devPreview.handle)
  assert.equal(devInstalled.plugin.id, localPluginId)

  // 2b. Upstream recall + required dependencies + program preview!
  cloudEnabled = true
  const makeRichPlan = (source, { withRecall = true, depBlocked = false } = {}) => ({
    token: HOST_TOKEN_MAIN,
    source,
    replaces: null,
    blocked: null,
    skipped: [],
    recall: withRecall
      ? {
          id: 'recall-2026-01',
          reason: {
            en: `Exfiltrated keys to ${PRIVATE_URL_CANARY}`,
            'zh-CN': `存在向 ${PRIVATE_URL_CANARY} 泄露密钥风险`,
          },
          advice: { en: 'Remove immediately', 'zh-CN': '建议立即移除' },
          recalledAt: 1_700_000_500_000,
        }
      : null,
    program: {
      bar: null,
      own: {
        platform: 'win32',
        arch: 'x64',
        run: null,
        url: `https://releases.example.com/bin/helper-agent.exe?secret=${SECRET_CANARY}`,
        size: 12_345_678,
      },
      build: { hosted: true },
    },
    requires: [
      {
        plugin: 'kettu/already-here',
        state: 'installed',
        title: 'Core',
        pluginId: ghPluginId,
        plan: null,
      },
      {
        plugin: 'kettu/missing-unavail',
        state: 'unavailable',
        title: null,
        pluginId: null,
        plan: null,
      },
      {
        plugin: 'kettu/suite-dep',
        state: 'missing',
        title: 'Suite Dep',
        pluginId: null,
        plan: {
          token: HOST_TOKEN_REQ,
          source: { kind: 'kettu', id: 'depbbbbbbb' },
          replaces: null,
          blocked: depBlocked ? 'Dependency blocked' : null,
          skipped: [],
          contents: {
            name: 'suite-dep',
            title: 'Suite Dep',
            description: 'Required dependency',
            version: '1.1.0',
            author: 'Kettu',
            homepage: null,
            repository: null,
            license: 'MIT',
            titles: {},
            descriptions: {},
            kettu: null,
            icon: null,
            skills: [],
            servers: [],
            commands: [],
            roles: [],
            workflows: [],
            themes: [],
            templates: [],
            script: { entry: 'dep.js', api: 1 },
            permissions: ['tools'],
            events: [],
            settings: [],
            tools: [],
            views: [],
            mentions: [],
            links: [],
            hooks: false,
            warnings: [],
          },
        },
      },
    ],
    contents: {
      name: 'suite-main',
      title: 'Suite Main',
      description: 'Main plugin with native program and dependency',
      version: '2.0.0',
      author: 'Kettu',
      homepage: null,
      repository: null,
      license: 'MIT',
      titles: {},
      descriptions: {},
      programs: { start: 'demand', headless: true },
      kettu: null,
      icon: null,
      skills: [],
      servers: [],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: { entry: 'main.js', api: 1 },
      permissions: ['native', 'tools'],
      events: [],
      settings: [],
      tools: [],
      views: [],
      mentions: [],
      links: [],
      hooks: false,
      warnings: [],
    },
  })

  // Blocked dependency refuses cleanly and discards parent token.
  nextPlanFactory = (source) => makeRichPlan(source, { withRecall: false, depBlocked: true })
  const blockedDepPreview = await lifecycle.inspectPlugin({ kind: 'kettu', id: 'plugaaaaaa' })
  assertNoCanaries(blockedDepPreview, 'blocked dep preview')
  assert.equal(blockedDepPreview.installable, false)
  assert.equal(blockedDepPreview.refusalReason, 'host_blocked')

  // Recalled package with missing dependency -> preview surfaces recall + requires + program without leaking HOST_TOKEN_REQ!
  nextPlanFactory = (source) => makeRichPlan(source, { withRecall: true })
  const richPreview = await lifecycle.inspectPlugin({ kind: 'kettu', id: 'plugaaaaaa' })
  assertNoCanaries(richPreview, 'rich recall+requires+program preview')
  assert.equal(richPreview.installable, true)
  assert.equal(richPreview.installCount, 2)
  assert.equal(richPreview.native, true)
  assert.equal(richPreview.recall.id, 'recall-2026-01')
  assert.ok(richPreview.recall.reason.includes('泄露密钥风险'))
  assert.equal(richPreview.recall.advice, '建议立即移除')
  assert.deepEqual(richPreview.program, {
    bar: null,
    name: 'helper-agent.exe',
    sizeBytes: 12_345_678,
    fromFolder: false,
    start: 'demand',
    headless: true,
    hostedBuild: true,
  })
  assert.equal(richPreview.requires.length, 3)
  assert.equal(richPreview.requires[2].plan.name, 'suite-dep')

  // Installing recalled package WITHOUT acceptRecall MUST fail with conflict & discard token.
  await assert.rejects(() => lifecycle.installPlugin(richPreview.handle), {
    name: 'PreviewError',
    code: 'conflict',
  })

  // Re-inspect and install WITH wrong acceptRecall -> conflict.
  const richPreviewWrong = await lifecycle.inspectPlugin({ kind: 'kettu', id: 'plugaaaaaa' })
  await assert.rejects(
    () => lifecycle.installPlugin(richPreviewWrong.handle, { acceptRecall: 'wrong-recall-id' }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-inspect and install WITH exact acceptRecall -> sends token, acceptRecall, and required!
  const richPreviewOk = await lifecycle.inspectPlugin({ kind: 'kettu', id: 'plugaaaaaa' })
  calls.length = 0
  const richInstalled = await lifecycle.installPlugin(richPreviewOk.handle, {
    acceptRecall: 'recall-2026-01',
  })
  assertNoCanaries(richInstalled, 'rich install result')
  assert.deepEqual(calls.find(([m]) => m === 'plugins.install')[1], {
    token: HOST_TOKEN_MAIN,
    acceptRecall: 'recall-2026-01',
    required: [HOST_TOKEN_REQ],
  })
  assert.equal(richInstalled.plugin.id, mainPluginId)
  assert.ok(richInstalled.installed.some((p) => p.id === depPluginId))

  // includeRequired: false omits required tokens while still passing acceptRecall.
  const richPreviewAlone = await lifecycle.inspectPlugin({ kind: 'kettu', id: 'plugaaaaaa' })
  calls.length = 0
  await lifecycle.installPlugin(richPreviewAlone.handle, {
    acceptRecall: 'recall-2026-01',
    includeRequired: false,
  })
  assert.deepEqual(calls.find(([m]) => m === 'plugins.install')[1], {
    token: HOST_TOKEN_MAIN,
    acceptRecall: 'recall-2026-01',
  })

  // 2c. Undoable uninstall + restorePlugin!
  calls.length = 0
  const undoUninstall = await lifecycle.uninstallPlugin(mainPluginId, { undoable: true })
  assertNoCanaries(undoUninstall, 'undoable uninstall')
  assert.equal(undoUninstall.undoable, true)
  assert.equal(
    undoUninstall.installed.some((p) => p.id === mainPluginId),
    false,
  )
  assert.deepEqual(calls.find(([m]) => m === 'plugins.uninstall')[1], {
    pluginId: mainPluginId,
    undoable: true,
  })

  calls.length = 0
  const restored = await lifecycle.restorePlugin(mainPluginId)
  assertNoCanaries(restored, 'restorePlugin')
  assert.equal(restored.action, 'restorePlugin')
  assert.equal(restored.plugin.id, mainPluginId)
  assert.ok(restored.installed.some((p) => p.id === mainPluginId))
  assert.ok(known.ids.includes(mainPluginId))

  // Invalid pluginId rejected before calling host.
  calls.length = 0
  await assert.rejects(() => lifecycle.restorePlugin('bad-id'), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  assert.equal(calls.length, 0)

  // Restore failure + list refresh failure preserves primary error and emits safe stale event.
  emitted.length = 0
  failRestore = true
  failListAfterRestore = true
  const stderrChunks = []
  const origWrite = process.stderr.write
  process.stderr.write = (chunk) => {
    stderrChunks.push(String(chunk))
    return true
  }
  try {
    await assert.rejects(() => lifecycle.restorePlugin(mainPluginId), { code: 'conflict' })
  } finally {
    process.stderr.write = origWrite
    failRestore = false
    failListAfterRestore = false
  }
  const stderrText = stderrChunks.join('')
  assertNoCanaries(stderrText, 'restore failure stderr')
  assert.ok(stderrText.includes('[market-plugins] refresh_restore failed: request_failed'))
  assert.ok(
    emitted.some((e) => e.data.event === 'changed' && e.data.scope === 'plugins' && e.data.stale),
  )

  // Non-undoable uninstall without version works cleanly.
  calls.length = 0
  const plainUninstall = await lifecycle.uninstallPlugin(depPluginId)
  assert.equal(plainUninstall.undoable, false)
  assert.deepEqual(calls.find(([m]) => m === 'plugins.uninstall')[1], { pluginId: depPluginId })

  await lifecycle.close()
}

async function verifyRealHostLifecycle(mod, hostMods) {
  const { MarketPluginLifecycle } = mod
  const { PluginsService, emptyPluginsFile, inspectLocalPath, applyListEdit } = hostMods

  const root = await mkdtemp(path.join(os.tmpdir(), 'kettu-live-market-plugins-e2e-'))
  try {
    const userDataPath = path.join(root, 'user-data')
    await mkdir(userDataPath, { recursive: true })
    const settings = { skills: [], servers: [] }
    let persisted = emptyPluginsFile()
    const workflowsInstalled = new Map()
    const keptSkillDirs = new Set()

    const pluginsService = new PluginsService({
      userDataPath,
      file: {
        load: async () => structuredClone(persisted),
        save: (next) => {
          persisted = structuredClone(next)
        },
        flush: async () => {},
      },
      log: () => {},
      appVersion: '1.0.0',
      settings: async () => ({
        skills: [...settings.skills],
        servers: [...settings.servers],
      }),
      editSettings: async (edit) => {
        if (edit.skills) settings.skills = applyListEdit(settings.skills, edit.skills)
        if (edit.servers) settings.servers = applyListEdit(settings.servers, edit.servers)
      },
      keepSkill: async (id) => {
        keptSkillDirs.add(id)
      },
      workflows: {
        install: async (_text, origin) => {
          const wfId = `wf:${origin.pluginId}:${origin.name}`
          workflowsInstalled.set(wfId, origin)
          return wfId
        },
        remove: async (pid, keep = []) => {
          for (const [k, v] of workflowsInstalled) {
            if (v.pluginId === pid && !keep.includes(v.name)) workflowsInstalled.delete(k)
          }
        },
        changed: () => {},
      },
      kettu: async () => {
        throw new Error('offline')
      },
      listing: async () => ({ state: 'gone' }),
      changed: () => {},
    })

    const inspectedTempDirs = []
    const known = { ids: [] }
    const ctx = {
      profile: userDataPath,
      locale: () => 'en',
      cloud: () => false,
      emit: () => {},
      port: {
        async request(method, params) {
          switch (method) {
            case 'market.inspectLocal':
              return inspectLocalPath(params.path, '1.0.0')
            case 'plugins.inspect':
              if (
                params.source.kind === 'local' &&
                params.source.path.includes('kettu-plugin-zip-')
              ) {
                inspectedTempDirs.push(params.source.path)
              }
              return pluginsService.inspect(params.source)
            case 'plugins.install':
              return pluginsService.install(params.token, params.acceptRecall, params.required)
            case 'plugins.discard':
              pluginsService.discard(params.token)
              return
            case 'plugins.list':
              return { plugins: await pluginsService.list() }
            case 'plugins.uninstall':
              await pluginsService.uninstall(
                params.pluginId,
                params.undoable ? { undoable: true } : undefined,
              )
              return
            case 'plugins.restore':
              return pluginsService.restore(params.pluginId)
            default:
              throw new Error(`Unexpected real host RPC: ${method}`)
          }
        },
      },
    }

    const lifecycle = new MarketPluginLifecycle(ctx, makeHelpers(known))

    const SCHEMA = 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json'
    const MCP_SCHEMA = 'https://agent-plugins.org/schemas/1.0.0/mcp.schema.json'

    // A. Real local folder plugin (with skill, stdio + loopback HTTP MCP, command, script & perms).
    const folderDir = path.join(root, 'local-folder-plugin')
    await mkdir(path.join(folderDir, 'skills', 'audit'), { recursive: true })
    await mkdir(path.join(folderDir, 'bin'), { recursive: true })
    await mkdir(path.join(folderDir, 'sh.kettu', 'commands'), { recursive: true })
    await writeFile(
      path.join(folderDir, 'plugin.json'),
      JSON.stringify({
        $schema: SCHEMA,
        name: 'local-audit',
        displayName: 'Local Audit',
        description: 'Audits local changes',
        extensions: {
          'sh.kettu': {
            format: 1,
            script: './sh.kettu/index.js',
            api: 1,
            permissions: ['sessions.summary', 'tools'],
            events: ['session.turnEnded'],
            tools: [
              {
                name: 'run_audit',
                description: 'Run audit',
                inputSchema: { type: 'object', properties: {}, additionalProperties: false },
              },
            ],
          },
        },
      }),
    )
    await writeFile(
      path.join(folderDir, 'sh.kettu', 'index.js'),
      'export function run_audit() { return "ok" }\n',
    )
    await writeFile(
      path.join(folderDir, 'skills', 'audit', 'SKILL.md'),
      '---\nname: audit\ndescription: Audits repo.\n---\nAudit.\n',
    )
    await writeFile(path.join(folderDir, 'bin', 'audit-mcp.js'), '#!/usr/bin/env node\n')
    await writeFile(
      path.join(folderDir, 'mcp.json'),
      JSON.stringify({
        $schema: MCP_SCHEMA,
        mcpServers: {
          stdio_srv: { type: 'stdio', command: './bin/audit-mcp.js', args: ['${PLUGIN_DATA}'] },
          local_http: { type: 'streamable-http', url: 'http://127.0.0.1:9191/mcp' },
        },
      }),
    )
    await writeFile(
      path.join(folderDir, 'sh.kettu', 'commands', 'audit.md'),
      '---\ndescription: Run audit\n---\nAudit now.\n',
    )

    const folderDisc = await lifecycle.discoverLocalPlugins(folderDir)
    assert.equal(folderDisc.candidates.length, 1)
    assert.equal(folderDisc.candidates[0].valid, true)
    assert.equal(folderDisc.candidates[0].isArchive, false)

    const folderPreview = await lifecycle.inspectPlugin({
      kind: 'candidate',
      handle: folderDisc.candidates[0].handle,
    })
    assert.equal(folderPreview.installable, true)
    assert.equal(folderPreview.name, 'local-audit')
    assert.equal(folderPreview.version, '')
    assert.equal(folderPreview.development, true)
    assert.equal(folderPreview.hasScript, true)
    assert.equal(folderPreview.servers.length, 2)
    assert.ok(folderPreview.servers.some((s) => s.serverType === 'stdio'))
    assert.ok(folderPreview.servers.some((s) => s.host === '127.0.0.1:9191'))

    const folderInstalled = await lifecycle.installPlugin(folderPreview.handle)
    assert.equal(folderInstalled.plugin.name, 'local-audit')
    assert.equal(folderInstalled.plugin.enabled, true)
    assert.equal(settings.skills.length, 1)
    assert.equal(settings.servers.length, 2)

    // Uninstall real folder plugin cleanly.
    const folderUninstalled = await lifecycle.uninstallPlugin(folderInstalled.plugin.id)
    assert.equal(folderUninstalled.installed.length, 0)
    assert.equal(settings.skills.length, 0)
    assert.equal(settings.servers.length, 0)

    // B. Real .zip plugin archive (with single top-level wrapper folder, skill, stdio server, script)!
    const zipPath = path.join(root, 'zipped-helper-1.2.0.zip')
    const zipBytes = buildStoredZip({
      'zipped-helper-1.2.0/plugin.json': JSON.stringify({
        $schema: SCHEMA,
        name: 'zipped-helper',
        displayName: 'Zipped Helper',
        version: '1.2.0',
        license: 'MIT',
        extensions: {
          'sh.kettu': {
            format: 1,
            script: './sh.kettu/main.js',
            api: 1,
            permissions: ['sessions.summary'],
            events: ['session.started'],
          },
        },
      }),
      'zipped-helper-1.2.0/sh.kettu/main.js': 'export default {}\n',
      'zipped-helper-1.2.0/skills/zip-skill/SKILL.md':
        '---\nname: zip-skill\ndescription: Skill from zip.\n---\nZip skill.\n',
      'zipped-helper-1.2.0/mcp.json': JSON.stringify({
        $schema: MCP_SCHEMA,
        mcpServers: {
          zip_mcp: { type: 'stdio', command: 'node', args: ['-v'] },
        },
      }),
    })
    await writeFile(zipPath, zipBytes)

    const zipDisc = await lifecycle.discoverLocalPlugins(zipPath)
    assert.equal(zipDisc.candidates.length, 1)
    assert.equal(zipDisc.candidates[0].valid, true)
    assert.equal(zipDisc.candidates[0].isArchive, true)

    const zipPreview = await lifecycle.inspectPlugin({
      kind: 'candidate',
      handle: zipDisc.candidates[0].handle,
    })
    assert.equal(zipPreview.installable, true)
    assert.equal(zipPreview.fromArchive, true)
    assert.equal(zipPreview.development, false)
    assert.equal(zipPreview.sourceLabel, 'zipped-helper-1.2.0.zip')
    assert.equal(zipPreview.name, 'zipped-helper')
    assert.equal(zipPreview.version, '1.2.0')
    assert.equal(zipPreview.servers.length, 1)
    assert.equal(zipPreview.servers[0].serverType, 'stdio')
    assert.equal(inspectedTempDirs.length, 1)
    const stagedZipDir = inspectedTempDirs[0]
    assert.equal(existsSync(stagedZipDir), true)

    const zipInstalled = await lifecycle.installPlugin(zipPreview.handle)
    assert.equal(zipInstalled.plugin.name, 'zipped-helper')
    assert.equal(zipInstalled.plugin.version, '1.2.0')
    assert.equal(settings.skills.length, 1)
    assert.equal(settings.servers.length, 1)
    // Staging temp dir must be cleaned up immediately after install copies files into host data!
    assert.equal(existsSync(stagedZipDir), false)

    // Discard cleans up staged zip temp dir too!
    const zipPreview2 = await lifecycle.inspectPlugin({ kind: 'local', path: zipPath })
    assert.equal(inspectedTempDirs.length, 2)
    const stagedZipDir2 = inspectedTempDirs[1]
    assert.equal(existsSync(stagedZipDir2), true)
    await lifecycle.discardHandle(zipPreview2.handle)
    assert.equal(existsSync(stagedZipDir2), false)

    // Invalid / missing / traversal / non-plugin .zip errors cleanly without leaking temp dirs.
    await assert.rejects(
      () => lifecycle.inspectPlugin({ kind: 'local', path: path.join(root, 'missing.zip') }),
      { name: 'PreviewError', code: 'not_found' },
    )
    const badZipPath = path.join(root, 'corrupt.zip')
    await writeFile(badZipPath, 'not a zip archive at all')
    await assert.rejects(() => lifecycle.inspectPlugin({ kind: 'local', path: badZipPath }), {
      name: 'PreviewError',
      code: 'invalid_request',
    })
    const noManifestZip = path.join(root, 'no-manifest.zip')
    await writeFile(noManifestZip, buildStoredZip({ 'readme.txt': 'hello' }))
    await assert.rejects(() => lifecycle.inspectPlugin({ kind: 'local', path: noManifestZip }), {
      name: 'PreviewError',
      code: 'invalid_request',
    })
    const traversalZip = path.join(root, 'traversal.zip')
    await writeFile(
      traversalZip,
      buildStoredZip({
        '../evil.txt': 'escape',
        'plugin.json': JSON.stringify({ $schema: SCHEMA, name: 'evil' }),
      }),
    )
    await assert.rejects(() => lifecycle.inspectPlugin({ kind: 'local', path: traversalZip }), {
      name: 'PreviewError',
      code: 'invalid_request',
    })

    // Real undoable uninstall + restore round-trip when synced PluginsService supports restore().
    if (typeof pluginsService.restore === 'function') {
      const undoRes = await lifecycle.uninstallPlugin(zipInstalled.plugin.id, { undoable: true })
      assert.equal(undoRes.undoable, true)
      assert.equal(undoRes.installed.length, 0)
      assert.equal(settings.skills.length, 0)
      assert.equal(settings.servers.length, 0)

      const restoredRes = await lifecycle.restorePlugin(zipInstalled.plugin.id)
      assert.equal(restoredRes.plugin.id, zipInstalled.plugin.id)
      assert.equal(restoredRes.installed.length, 1)
      assert.equal(settings.skills.length, 1)
      assert.equal(settings.servers.length, 1)
    }

    // Final uninstall of zip-installed plugin.
    const zipUninstalled = await lifecycle.uninstallPlugin(zipInstalled.plugin.id)
    assert.equal(zipUninstalled.installed.length, 0)
    assert.equal(settings.skills.length, 0)
    assert.equal(settings.servers.length, 0)

    // C. Real multi-plugin .zip archive (nested plugin folders inside one .zip).
    const multiZipPath = path.join(root, 'multi-suite.zip')
    await writeFile(
      multiZipPath,
      buildStoredZip({
        'packages/alpha/plugin.json': JSON.stringify({
          $schema: SCHEMA,
          name: 'zip-alpha',
          displayName: 'Zip Alpha',
          version: '0.1.0',
          description: 'First nested plugin',
        }),
        'packages/alpha/skills/alpha-skill/SKILL.md':
          '---\nname: alpha-skill\ndescription: Alpha skill.\n---\nAlpha.\n',
        'packages/beta/plugin.json': JSON.stringify({
          $schema: SCHEMA,
          name: 'zip-beta',
          displayName: 'Zip Beta',
          version: '0.2.0',
          description: 'Second nested plugin',
        }),
      }),
    )

    const multiDisc = await lifecycle.discoverLocalPlugins(multiZipPath)
    assert.equal(multiDisc.candidates.length, 2)
    assert.deepEqual(
      multiDisc.candidates.map((c) => [c.name, c.subpath, c.isArchive, c.valid]),
      [
        ['Zip Alpha', 'alpha', true, true],
        ['Zip Beta', 'beta', true, true],
      ],
    )

    const alphaPreview = await lifecycle.inspectPlugin({
      kind: 'candidate',
      handle: multiDisc.candidates[0].handle,
    })
    assert.equal(alphaPreview.installable, true)
    assert.equal(alphaPreview.fromArchive, true)
    assert.equal(alphaPreview.name, 'zip-alpha')
    assert.equal(alphaPreview.sourceLabel, 'multi-suite.zip · alpha')
    const alphaStagingDir = inspectedTempDirs.at(-1)
    assert.equal(existsSync(alphaStagingDir), true)

    const alphaInstalled = await lifecycle.installPlugin(alphaPreview.handle)
    assert.equal(alphaInstalled.plugin.name, 'zip-alpha')
    assert.equal(settings.skills.length, 1)
    assert.equal(existsSync(alphaStagingDir), false)

    await lifecycle.uninstallPlugin(alphaInstalled.plugin.id)
    assert.equal(settings.skills.length, 0)

    await lifecycle.close()
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

async function verifyMarketServicePluginRoutes(marketMod) {
  const { MarketService } = marketMod
  const calls = []
  let installed = []
  const now = Date.now()
  const hostToken = HOST_TOKEN_MAIN
  const depToken = HOST_TOKEN_REQ
  const pluginId = 'p555555555555'

  const makeRouteInstalled = () => ({
    id: pluginId,
    source: {
      kind: 'github',
      url: 'https://github.com/acme/bundle/tree/main/packages/bundle-plugin',
    },
    installedAt: now,
    updatedAt: now,
    enabled: true,
    state: 'ready',
    error: null,
    development: false,
    settings: {},
    secretsSet: [],
    contents: {
      name: 'bundle-plugin',
      title: 'Bundle Plugin',
      description: 'GitHub plugin',
      version: null,
      license: 'MIT',
      skills: [{ name: 'helper' }],
      servers: [],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: { entry: 'index.js', api: 1 },
      permissions: ['sessions.summary'],
      events: [],
      settings: [],
      tools: [{ name: 'run' }],
      views: [],
      mentions: [],
      links: [],
      hooks: false,
      warnings: [],
    },
    kept: { skills: [], servers: [], workflows: [] },
    previous: null,
    held: null,
    availableUpdate: null,
    updateError: null,
  })

  const fakePort = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'market.inspectGithub':
          return {
            owner: 'acme',
            repo: 'bundle',
            ref: 'main',
            commit: 'a'.repeat(40),
            rootPath: '',
            canonicalUrl: 'https://github.com/acme/bundle',
            items: [
              {
                kind: 'agent-plugin',
                key: 'gh:0',
                name: 'Bundle Plugin',
                slug: 'bundle-plugin',
                version: '1.0.0',
                description: 'GitHub plugin',
                subpath: 'packages/bundle-plugin',
                githubUrl: 'https://github.com/acme/bundle/tree/main/packages/bundle-plugin',
                valid: true,
                summary: { script: true, tools: 1, views: 0, permissions: ['sessions.summary'] },
              },
            ],
          }
        case 'plugins.inspect':
          return {
            token: hostToken,
            expiresAt: now + 60_000,
            source: params.source,
            development: false,
            blocked: null,
            contents: {
              name: 'bundle-plugin',
              title: 'Bundle Plugin',
              description: 'GitHub plugin',
              version: null,
              license: 'MIT',
              skills: [{ name: 'helper' }],
              servers: [],
              commands: [],
              roles: [],
              workflows: [],
              themes: [],
              templates: [],
              tools: [{ name: 'run' }],
              views: [],
              channels: [],
              botChannels: [],
              mentions: [],
              actions: [],
              links: [],
              slots: [],
              provides: [],
              settings: [],
              script: { entry: 'index.js', api: 1 },
              permissions: ['sessions.summary'],
              events: [],
              hooks: false,
              warnings: [],
            },
            replaces: null,
            skipped: [],
            recall: {
              id: 'rec-gh-1',
              reason: { en: 'Review before installing' },
              advice: { en: 'Use caution' },
              recalledAt: now - 1000,
            },
            requires: [
              {
                plugin: 'core-dep',
                state: 'missing',
                title: 'Core Dep',
                plan: {
                  token: depToken,
                  expiresAt: now + 60_000,
                  source: { kind: 'kettu', id: 'depbbbbbbb' },
                  development: false,
                  blocked: null,
                  contents: {
                    name: 'core-dep',
                    title: 'Core Dep',
                    description: 'Shared dep',
                    version: '2.0.0',
                    license: 'MIT',
                    skills: [],
                    servers: [],
                    commands: [],
                    roles: [],
                    workflows: [],
                    themes: [],
                    templates: [],
                    tools: [],
                    views: [],
                    channels: [],
                    botChannels: [],
                    mentions: [],
                    actions: [],
                    links: [],
                    slots: [],
                    provides: [{ id: 'core.api' }],
                    settings: [],
                    script: null,
                    permissions: [],
                    events: [],
                    hooks: false,
                    warnings: [],
                  },
                  replaces: null,
                  skipped: [],
                },
              },
            ],
          }
        case 'plugins.discard':
          return
        case 'plugins.install': {
          const item = makeRouteInstalled()
          installed = [item]
          return item
        }
        case 'plugins.list':
          return { plugins: installed }
        case 'plugins.uninstall':
          installed = []
          return
        case 'plugins.restore': {
          const restored = makeRouteInstalled()
          installed = [restored]
          return restored
        }
        default:
          throw new Error(`Unexpected MarketService route RPC: ${method}`)
      }
    },
    onNotification: () => () => {},
  }

  const svc = new MarketService({
    profile: path.join(os.tmpdir(), 'kettu-market-route-test'),
    locale: () => 'en',
    cloud: () => false,
    emit: () => {},
    port: fakePort,
  })

  try {
    let tok = 1
    const send = (data) => svc.handle(0, tok++, data)

    // 1. discoverPlugins (GitHub shorthand)
    const disc = await send({
      action: 'discoverPlugins',
      sourceKind: 'github',
      url: 'acme/bundle',
    })
    assert.equal(disc.sourceKind, 'github')
    assert.equal(disc.candidates.length, 1)
    assert.match(disc.candidates[0].handle, /^cand_[0-9a-f]{32}$/)

    // 2. inspectPlugin via candidate handle
    const preview = await send({
      action: 'inspectPlugin',
      source: { kind: 'candidate', handle: disc.candidates[0].handle },
    })
    assert.equal(preview.installable, true)
    assert.equal(preview.listingId, '')
    assert.equal(preview.version, '')
    assert.equal(preview.installCount, 2)
    assert.equal(preview.recall.id, 'rec-gh-1')

    // 3. installPlugin without listingId/version + with acceptRecall & required deps
    const inst = await send({
      action: 'installPlugin',
      handle: preview.handle,
      acceptRecall: 'rec-gh-1',
      confirm: true,
    })
    assert.equal(inst.plugin.id, pluginId)
    const installCall = calls.find(([m]) => m === 'plugins.install')
    assert.deepEqual(installCall[1], {
      token: hostToken,
      acceptRecall: 'rec-gh-1',
      required: [depToken],
    })

    // 4. uninstallPlugin without version + undoable: true
    const uninst = await send({
      action: 'uninstallPlugin',
      pluginId,
      undoable: true,
      confirm: true,
    })
    assert.equal(uninst.undoable, true)
    assert.equal(uninst.installed.length, 0)
    const uninstCall = calls.find(([m]) => m === 'plugins.uninstall')
    assert.deepEqual(uninstCall[1], { pluginId, undoable: true })

    // 5. restorePlugin
    const restored = await send({
      action: 'restorePlugin',
      pluginId,
    })
    assert.equal(restored.plugin.id, pluginId)
    assert.equal(restored.installed.length, 1)

    // 6. Reject malformed inputs cleanly
    await assert.rejects(
      () => send({ action: 'discoverPlugins', sourceKind: 'local', path: 'relative/path' }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(() => send({ action: 'restorePlugin', pluginId: '../bad' }), {
      name: 'PreviewError',
      code: 'invalid_request',
    })
  } finally {
    await svc.close()
  }
}

export async function verifyLiveMarketPlugins(mod, hostMods, marketMod) {
  await verifyContractAndMocks(mod)
  if (hostMods) {
    await verifyRealHostLifecycle(mod, hostMods)
  }
  if (marketMod) {
    await verifyMarketServicePluginRoutes(marketMod)
  }
}

if (import.meta.main) {
  const { readdir } = await import('node:fs/promises')
  const { runnerImport: viteImport } = await import('vite')
  const repoRoot = path.resolve(import.meta.dirname, '../../..')
  let prebuiltKernel = process.env.KETTU_TEST_KERNEL_FILE || null
  if (!prebuiltKernel) {
    const devBundle = path.join(
      repoRoot,
      'out',
      'desktop-live',
      'dev-bundle',
      'bundle',
      'kettu-host.node',
    )
    if (existsSync(devBundle)) {
      prebuiltKernel = devBundle
    } else {
      const kernelDir = path.join(repoRoot, 'out', 'host-kernel')
      const files = await readdir(kernelDir).catch(() => [])
      const found = files.find((name) => /^kettu-host-[0-9a-f]+\.node$/i.test(name))
      if (found) prebuiltKernel = path.join(kernelDir, found)
    }
  }

  let runnerImportFn
  let define = {}
  if (prebuiltKernel) {
    runnerImportFn = viteImport
    define = { __KETTU_KERNEL_FILE__: JSON.stringify(prebuiltKernel) }
  } else {
    runnerImportFn = (await import('./host-import.mjs')).runnerImport
  }

  const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
  const load = (rel) =>
    runnerImportFn(path.resolve(import.meta.dirname, rel), {
      resolve: { alias },
      define,
      logLevel: 'silent',
    }).then((res) => res.module)

  const [mod, marketMod, serviceMod, storeMod, inspectMod, settingsMod] = await Promise.all([
    load('./live-market-plugins.ts'),
    load('./live-market.ts'),
    load('../../../src/agent-host/plugins/service.ts'),
    load('../../../src/agent-host/plugins/store.ts'),
    load('../../../src/agent-host/marketplace/inspect.ts'),
    load('../../../src/shared/settings.ts'),
  ])

  await verifyLiveMarketPlugins(
    mod,
    {
      PluginsService: serviceMod.PluginsService,
      emptyPluginsFile: storeMod.emptyPluginsFile,
      inspectLocalPath: inspectMod.inspectLocalPath,
      applyListEdit: settingsMod.applyListEdit,
    },
    marketMod,
  )
  console.log('Live market plugins checks passed.')
}
