// Isolated temp-dir end-to-end smoke test for the unified Marketplace "+ Add" &
// "Import from your agents" wizard against REAL host services on disk.
// Never touches the real user account/profile or external network.
// Run alone with `node native/desktop/preview/live-market-add-smoke.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { gzipSync } from 'node:zlib'

function tarEntry(filePath, content) {
  const data = Buffer.isBuffer(content) ? content : Buffer.from(content, 'utf8')
  const header = Buffer.alloc(512, 0)
  header.write(filePath, 0, 100, 'utf8')
  header.write('0000644\0', 100, 8, 'ascii')
  header.write('0000000\0', 108, 8, 'ascii')
  header.write('0000000\0', 116, 8, 'ascii')
  header.write(`${data.length.toString(8).padStart(11, '0')}\0`, 124, 12, 'ascii')
  header.write('00000000000\0', 136, 12, 'ascii')
  header.fill(0x20, 148, 156)
  header.write('0', 156, 1, 'ascii')
  header.write('ustar\0', 257, 6, 'ascii')
  header.write('00', 263, 2, 'ascii')
  let sum = 0
  for (let i = 0; i < 512; i++) sum += header[i]
  header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii')
  const pad = (512 - (data.length % 512)) % 512
  return Buffer.concat([header, data, Buffer.alloc(pad, 0)])
}

function makeTarGz(rootDir, files) {
  const blocks = Object.entries(files).map(([rel, body]) => tarEntry(`${rootDir}/${rel}`, body))
  return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024, 0)]))
}

function validThemeJson(name, bg) {
  return JSON.stringify(
    {
      kettuTheme: 2,
      name,
      version: '1.0.0',
      description: `${name} smoke theme`,
      dark: {
        colors: {
          'bg-app': bg,
          'bg-surface': '#1e222a',
          'text-primary': '#f4f6fa',
        },
      },
      light: {
        colors: {
          'bg-app': '#ffffff',
          'bg-surface': '#f5f7fb',
          'text-primary': '#111827',
        },
      },
    },
    null,
    2,
  )
}

function validWorkflowYaml(name) {
  return [
    'format: 1',
    `name: ${name}`,
    'description: Smoke test workflow',
    'steps:',
    '  - id: inspect',
    '    name: Inspect changes',
    '    prompt: Inspect the repository diff.',
    '    outcomes:',
    '      - name: Done',
    '        end: done',
  ].join('\n')
}

function validAvatarPackJson(name) {
  return JSON.stringify(
    {
      format: 1,
      name,
      version: '1.0.0',
      description: 'Smoke avatar pack',
      avatars: [
        {
          id: 'fox',
          name: 'Fox',
          mode: 'fullBleed',
          states: {
            idle: 'assets/idle.svg',
          },
        },
      ],
    },
    null,
    2,
  )
}

const VALID_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128"><circle cx="64" cy="64" r="56" fill="#ff7a00"/></svg>'

export async function verifyUnifiedWizardSmoke({
  MarketAdd,
  MarketSkills,
  LiveSettings,
  LiveMcpInstall,
  MarketSkillsService,
  McpDiscoveryService,
  WorkflowLibrary,
  AvatarPackStore,
  answerThemeCall,
  inspectGithubToAdd,
  inspectLocalPath,
  extractGithubThemeFiles,
  workflowsFile,
}) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-wizard-smoke-'))
  const profileDir = path.join(root, 'profile')
  const dropDir = path.join(root, 'local-multi-drop')
  const fakeHome = path.join(root, 'fake-home')
  await Promise.all([
    mkdir(profileDir, { recursive: true }),
    mkdir(dropDir, { recursive: true }),
    mkdir(fakeHome, { recursive: true }),
  ])

  const settings = new LiveSettings(profileDir, 'en')
  const storedMarketKeys = new Map()
  const credentials = {
    async installMarketKeys(entries, publish) {
      for (const entry of entries) {
        if (Object.keys(entry.secrets).length > 0) {
          storedMarketKeys.set(entry.server.id, { ...entry.secrets })
        }
      }
      await publish()
    },
    async pruneMarketKeys() {},
  }
  const mcpInstaller = new LiveMcpInstall(settings, credentials)
  const fakeHost = {
    mcpInstallResult(callId, error) {
      if (mcpInstallResolvers.has(callId)) {
        const resolve = mcpInstallResolvers.get(callId)
        mcpInstallResolvers.delete(callId)
        resolve(error)
      }
    },
  }
  const mcpInstallResolvers = new Map()
  let nextMcpCallId = 1

  // Build an in-memory multi-package GitHub repository tarball (2 plugins + 1 skill + 1 theme + 1 workflow + 1 invalid plugin).
  const ghCommit = 'b'.repeat(40)
  const ghTarball = makeTarGz(`acme-multi-${ghCommit}`, {
    'plugins/alpha/plugin.json': JSON.stringify({
      $schema: 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json',
      name: 'alpha-plugin',
      version: '1.0.0',
      description: 'First plugin',
      extensions: { 'sh.kettu': { format: 1, title: 'Alpha Plugin' } },
    }),
    'plugins/beta/plugin.json': JSON.stringify({
      $schema: 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json',
      name: 'beta-plugin',
      version: '1.2.0',
      description: 'Second plugin',
      extensions: { 'sh.kettu': { format: 1, title: 'Beta Plugin' } },
    }),
    'plugins/broken/plugin.json': '{ invalid json',
    'skills/gh-helper/SKILL.md':
      '---\nname: gh-helper\ndescription: GitHub helper skill\n---\n# GitHub Helper\nUse this skill.\n',
    'themes/aurora/theme.json': validThemeJson('Aurora GH', '#121826'),
    'workflows/gh-triage.yaml': validWorkflowYaml('GH Triage'),
  })

  const mockGithubFetch = async (input) => {
    const url = typeof input === 'string' ? input : input.url
    if (
      url.includes('api.github.com/repos/acme/multi/tarball') ||
      url.includes('codeload.github.com/acme/multi')
    ) {
      return new Response(ghTarball, { status: 200 })
    }
    if (url.includes('raw.githubusercontent.com/acme/multi')) {
      return new Response(validWorkflowYaml('GH Triage'), { status: 200 })
    }
    throw new Error(`Unexpected fetch URL in isolated smoke test: ${url}`)
  }

  // Real local multi-package drop folder with 4+ valid types + 1 invalid package.
  const localSkillDir = path.join(dropDir, 'skills', 'real-helper')
  const localThemeDir = path.join(dropDir, 'themes', 'sunset')
  const localThemeConflictDir = path.join(root, 'sunset-v2')
  const localWorkflowFile = path.join(dropDir, 'workflows', 'check-pr.yaml')
  const localAvatarDir = path.join(dropDir, 'avatars', 'fox-pack')
  const localBrokenPluginDir = path.join(dropDir, 'broken-plugin')
  await Promise.all([
    mkdir(localSkillDir, { recursive: true }),
    mkdir(localThemeDir, { recursive: true }),
    mkdir(localThemeConflictDir, { recursive: true }),
    mkdir(path.dirname(localWorkflowFile), { recursive: true }),
    mkdir(path.join(localAvatarDir, 'assets'), { recursive: true }),
    mkdir(localBrokenPluginDir, { recursive: true }),
  ])
  await Promise.all([
    writeFile(
      path.join(localSkillDir, 'SKILL.md'),
      '---\nname: real-helper\ndescription: Real local helper\n---\n# Real Helper\nBody text.\n',
    ),
    writeFile(path.join(localSkillDir, 'notes.txt'), 'Extra supporting note'),
    writeFile(path.join(localThemeDir, 'theme.json'), validThemeJson('Sunset Smoke', '#1b1420')),
    writeFile(
      path.join(localThemeConflictDir, 'theme.json'),
      validThemeJson('Sunset Smoke', '#26141a'),
    ),
    writeFile(localWorkflowFile, validWorkflowYaml('Check PR Smoke')),
    writeFile(path.join(localAvatarDir, 'avatars.json'), validAvatarPackJson('Fox Smoke')),
    writeFile(path.join(localAvatarDir, 'assets', 'idle.svg'), VALID_SVG),
    writeFile(path.join(localBrokenPluginDir, 'plugin.json'), '{ broken'),
  ])

  // Real external agent configs (MCP + broken config + external skill) inside isolated fakeHome.
  const claudeMcpFile = path.join(fakeHome, '.claude.json')
  const brokenMcpFile = path.join(fakeHome, '.codex-broken.json')
  const agentSkillDir = path.join(fakeHome, '.claude', 'skills', 'agent-helper')
  await mkdir(agentSkillDir, { recursive: true })
  await Promise.all([
    writeFile(
      claudeMcpFile,
      JSON.stringify({
        mcpServers: {
          linear: { type: 'http', url: 'https://mcp.linear.app/mcp' },
        },
      }),
    ),
    writeFile(brokenMcpFile, '{ invalid json'),
    writeFile(
      path.join(agentSkillDir, 'SKILL.md'),
      '---\nname: agent-helper\ndescription: Imported from Claude\n---\n# Agent Helper\n',
    ),
  ])

  // Instantiate REAL host services pointing strictly to profileDir.
  const skillsService = new MarketSkillsService({
    userDataPath: profileDir,
    settings: () => settings.snapshot().marketplace.skills,
    fetch: mockGithubFetch,
    inspect: (target, keep) => inspectLocalPath(target, '1.0.0', keep),
    ownSkills: () => ({}),
    readExternalSkills: async () => [
      {
        agentId: 'claude-code',
        name: 'agent-helper',
        description: 'Imported from Claude',
        path: path.join(agentSkillDir, 'SKILL.md'),
        enabled: true,
        plugin: null,
      },
    ],
  })

  const mcpDiscovery = new McpDiscoveryService({
    files: () => [
      { path: claudeMcpFile, agentId: 'claude-code', layout: 'claude' },
      { path: brokenMcpFile, agentId: 'codex', layout: 'claude' },
    ],
    library: () => settings.snapshot().marketplace.mcp,
    changed: () => {},
  })

  const workflowsDir = path.join(profileDir, 'workflows')
  const workflowLibrary = new WorkflowLibrary({
    dir: workflowsDir,
    file: workflowsFile(profileDir, () => {}),
    knownTools: () => ({ mcp: new Set(), skills: new Set() }),
    log: () => {},
    fetch: mockGithubFetch,
  })
  await workflowLibrary.load()

  const avatarPacks = new AvatarPackStore(profileDir)

  // Mirror real AgentHost.saveSkill (host:settings-call -> LiveSettings.applyHostMarketplaceEdit).
  const saveSkill = async (skill) => {
    await settings.applyHostMarketplaceEdit({ skillsEdit: { put: [skill] } }, true)
    return settings.snapshot()
  }

  // Mirror real AgentHost.themeCall (host:theme-call -> LiveThemes.answerCall -> ThemeStore).
  const themeCall = async (call) => {
    const answer = await settings.themes.answerCall(call)
    if ('error' in answer) throw new Error(answer.error)
    return answer.result
  }

  const port = {
    async request(method, params) {
      switch (method) {
        case 'agents.list':
          return [{ id: 'claude-code', name: 'Claude Code', disabled: false }]
        case 'market.inspectLocal':
          return await skillsService.inspectLocal(params.path)
        case 'market.releaseLocal':
          return await skillsService.releaseLocal(params.path)
        case 'market.inspectGithub':
          return await inspectGithubToAdd(params.url, '1.0.0', mockGithubFetch)
        case 'market.installLocalTheme': {
          const res = await themeCall({
            kind: 'installLocal',
            path: params.path,
            use: params.use !== false,
          })
          return res.result
        }
        case 'market.installGithubTheme': {
          const { files, github } = await extractGithubThemeFiles(params.url, mockGithubFetch)
          const res = await themeCall({
            kind: 'installGithub',
            files,
            github,
            use: params.use !== false,
          })
          return res.result
        }
        case 'market.previewLocalSkill':
          return await skillsService.previewLocalSkill(params.path)
        case 'market.addSkill':
          return await skillsService.add(params.source, saveSkill, params.reviewed)
        case 'market.importExternalSkill':
          return await skillsService.importExternalSkill(params, saveSkill)
        case 'workflows.add':
          return await workflowLibrary.add(params)
        case 'avatarPacks.installFolder':
          return await avatarPacks.installFromFolder(params.path)
        case 'market.discoverMcp':
          return await mcpDiscovery.scan()
        case 'market.importMcp': {
          const prepared = mcpDiscovery.prepare(params.choices)
          const callId = nextMcpCallId++
          const error = await new Promise((resolve) => {
            mcpInstallResolvers.set(callId, resolve)
            mcpInstaller.handle(fakeHost, {
              type: 'host:mcp-install',
              callId,
              entries: prepared,
            })
          })
          if (error) throw new Error(error)
          return prepared.map(({ server }) => server.id)
        }
        case 'market.skills':
          return {
            catalog: [],
            repositories: [],
            builtIn: [],
            error: null,
            own: [
              {
                agentId: 'claude-code',
                name: 'agent-helper',
                description: 'Imported from Claude',
                path: path.join(agentSkillDir, 'SKILL.md'),
                enabled: true,
                plugin: null,
              },
            ],
          }
        default:
          throw new Error(`Unexpected smoke RPC: ${method}`)
      }
    },
  }

  const ctx = {
    port,
    profile: profileDir,
    locale: () => 'en',
    cloud: () => true,
    marketplaceCatalog: () => true,
    emit: () => {},
  }

  try {
    await settings.load()
    await settings.bind(async () => {})
    const marketAdd = new MarketAdd(ctx, settings, mcpInstaller)
    const marketSkills = new MarketSkills(ctx, settings)

    // -------------------------------------------------------------------------
    // 1. Local multi-package folder: 4 real package kinds + 1 invalid package
    // -------------------------------------------------------------------------
    const localInspected = await marketAdd.handle(0, 1, {
      action: 'add.inspectLocal',
      path: dropDir,
    })
    assert.equal(localInspected.items.length, 5)
    const brokenLocal = localInspected.items.find((i) => !i.valid)
    assert.ok(brokenLocal, 'invalid plugin is surfaced with valid=false')
    assert.equal(brokenLocal.handle, null)
    assert.ok(brokenLocal.problem)

    // 1a. Theme (cold start, generation never initialized before!) -> real files on disk + settings.json colorTheme!
    const localThemeItem = localInspected.items.find((i) => i.kind === 'theme')
    assert.ok(localThemeItem?.valid && localThemeItem.handle)
    const themeInstalled = await marketAdd.handle(0, 2, {
      action: 'add.installTheme',
      handle: localThemeItem.handle,
      use: true,
    })
    assert.equal(themeInstalled.status, 'installed')
    assert.equal(
      settings.snapshot().appearance.colorTheme,
      themeInstalled.id,
      'theme install activates colorTheme in LiveSettings',
    )

    // 1b. Same-name local theme conflict -> returns conflict token -> add.replaceTheme replaces on disk!
    const conflictInspect = await marketAdd.handle(0, 3, {
      action: 'add.inspectLocal',
      path: localThemeConflictDir,
    })
    const conflictRes = await marketAdd.handle(0, 4, {
      action: 'add.installTheme',
      handle: conflictInspect.items[0].handle,
      use: true,
    })
    assert.equal(conflictRes.status, 'conflict')
    assert.equal(conflictRes.canReplace, true)
    const replacedRes = await marketAdd.handle(0, 5, {
      action: 'add.replaceTheme',
      token: conflictRes.token,
    })
    assert.equal(replacedRes.status, 'installed')

    // Re-inspect dropDir to get fresh handles for workflow & avatar pack.
    const dropAgain = await marketAdd.handle(0, 6, {
      action: 'add.inspectLocal',
      path: dropDir,
    })

    // 1c. Local Skill -> real files copied to <profile>/skills/ + persisted in settings.json!
    const localSkillItem = dropAgain.items.find((i) => i.kind === 'skill')
    const skillRes = await marketSkills.handle(0, 7, {
      action: 'skills.installLocal',
      folders: [localSkillItem.localPath],
      agents: 'all',
      conflict: 'check',
      confirm: true,
    })
    assert.equal(skillRes.status, 'installed')
    const diskSkillEntry = settings
      .snapshot()
      .marketplace.skills.find((s) => s.name === 'real-helper')
    assert.ok(diskSkillEntry, 'local skill persisted in settings')

    // 1d. Local Workflow -> persisted in WorkflowLibrary on disk!
    const localWfItem = dropAgain.items.find((i) => i.kind === 'workflow')
    const wfRes = await marketAdd.handle(0, 8, {
      action: 'add.installWorkflow',
      handle: localWfItem.handle,
    })
    assert.ok(wfRes.id)
    await workflowLibrary.flush()
    const wfDisk = await readFile(path.join(workflowsDir, `${wfRes.id}.yaml`), 'utf8')
    assert.ok(wfDisk.includes('Check PR Smoke'), 'workflow YAML persisted to workflows/ on disk')

    // 1e. Local Avatar Pack -> persisted in <profile>/avatar-packs/ on disk!
    const localAvatarItem = dropAgain.items.find((i) => i.kind === 'avatar-pack')
    const avRes = await marketAdd.handle(0, 9, {
      action: 'add.installAvatarPack',
      handle: localAvatarItem.handle,
    })
    assert.equal(avRes.ok, true)
    const avManifest = await stat(
      path.join(profileDir, 'avatar-packs', avRes.packId, 'avatars.json'),
    )
    assert.ok(avManifest.isFile(), 'avatar pack persisted on disk')

    // -------------------------------------------------------------------------
    // 2. Multi-package GitHub repository (2 plugins + skill + theme + workflow + invalid)
    // -------------------------------------------------------------------------
    const ghInspected = await marketAdd.handle(0, 10, {
      action: 'add.inspectGithub',
      url: 'github.com/acme/multi',
    })
    assert.equal(ghInspected.items.length, 6)
    const ghPlugins = ghInspected.items.filter((i) => i.kind === 'agent-plugin' && i.valid)
    assert.equal(ghPlugins.length, 2, 'both valid plugins discovered in multi-package repo')
    const ghBroken = ghInspected.items.find((i) => !i.valid)
    assert.ok(ghBroken && ghBroken.handle === null)

    // Install GitHub theme to disk via extractGithubThemeFiles + ThemeStore.
    const ghThemeItem = ghInspected.items.find((i) => i.kind === 'theme')
    const ghThemeRes = await marketAdd.handle(0, 11, {
      action: 'add.installTheme',
      handle: ghThemeItem.handle,
      use: true,
    })
    assert.equal(ghThemeRes.status, 'installed')
    assert.equal(settings.snapshot().appearance.colorTheme, ghThemeRes.id)

    // Install GitHub skill AND re-install (update) it to verify zero deadlock with saveSkill!
    const ghSkillItem = ghInspected.items.find((i) => i.kind === 'skill')
    const ghSkillFirst = await marketSkills.handle(0, 12, {
      action: 'skills.installGithub',
      url: ghSkillItem.githubUrl,
      agents: 'all',
      confirm: true,
    })
    assert.equal(ghSkillFirst.status, 'installed')
    const ghSkillReinstall = await marketSkills.handle(0, 13, {
      action: 'skills.installGithub',
      url: ghSkillItem.githubUrl,
      agents: 'all',
      confirm: true,
    })
    assert.equal(
      ghSkillReinstall.status,
      'installed',
      're-installing existing GitHub skill does not deadlock with host:settings-call saveSkill',
    )

    // -------------------------------------------------------------------------
    // 3. Real Agent Import (McpDiscovery + LiveMcpInstall + importExternalSkill -> disk!)
    // -------------------------------------------------------------------------
    const agentScan = await marketAdd.handle(0, 14, { action: 'add.importAgentsScan' })
    assert.equal(agentScan.canEdit, true)
    assert.equal(agentScan.mcp.length, 1)
    assert.equal(agentScan.mcp[0].name, 'linear')
    assert.equal(agentScan.skills.length, 1)
    assert.equal(agentScan.skills[0].name, 'agent-helper')
    assert.equal(agentScan.fileErrors.length, 1)
    assert.match(agentScan.fileErrors[0].message, /Invalid JSON/)

    const agentApplied = await marketAdd.handle(0, 15, {
      action: 'add.importAgentsApply',
      mcpHandles: [agentScan.mcp[0].handle],
      skillHandles: [agentScan.skills[0].handle],
    })
    assert.equal(agentApplied.importedMcpCount, 1)
    assert.equal(agentApplied.importedSkillCount, 1)
    assert.equal(agentApplied.failedCount, 0)
    assert.deepEqual(agentApplied.askFolders, [])

    await marketAdd.close()
    await marketSkills.close()
    mcpDiscovery.stop()
    await settings.readTrustedSnapshot()

    // Reopen a fresh LiveSettings on the isolated profile dir to prove real disk restart persistence!
    const rawSettingsText = await readFile(path.join(profileDir, 'settings.json'), 'utf8')
    assert.ok(rawSettingsText.includes('linear'), 'settings.json on disk contains imported MCP')
    assert.ok(
      rawSettingsText.includes('agent-helper'),
      'settings.json on disk contains imported agent skill',
    )
    const reopened = new LiveSettings(profileDir, 'en')
    await reopened.load()
    const persisted = reopened.snapshot()
    assert.ok(
      persisted.marketplace.mcp.some((m) => m.name === 'linear'),
      'imported agent MCP server survives restart from settings.json on disk',
    )
    assert.ok(
      persisted.marketplace.skills.some((s) => s.name === 'agent-helper'),
      'imported agent skill survives restart from settings.json on disk',
    )
    assert.ok(
      persisted.marketplace.skills.some((s) => s.name === 'real-helper'),
      'local wizard skill survives restart from settings.json on disk',
    )
    assert.ok(
      persisted.marketplace.skills.some((s) => s.name === 'gh-helper'),
      'GitHub wizard skill survives restart from settings.json on disk',
    )
    assert.equal(
      persisted.appearance.colorTheme,
      ghThemeRes.id,
      'GitHub theme selection survives restart from settings.json on disk',
    )
    assert.ok(answerThemeCall)
  } finally {
    await rm(root, { recursive: true, force: true }).catch(() => {})
  }
}

if (import.meta.main) {
  const { existsSync } = await import('node:fs')
  const { readdir } = await import('node:fs/promises')
  const { createServer } = await import('vite')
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
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    define: prebuiltKernel ? { __KETTU_KERNEL_FILE__: JSON.stringify(prebuiltKernel) } : {},
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const [
      addMod,
      skillsMod,
      settingsMod,
      mcpInstallMod,
      hostSkillsMod,
      mcpDiscoveryMod,
      workflowMod,
      avatarMod,
      themeCallMod,
      inspectMod,
    ] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-add.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-skills.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-settings.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-mcp-install.ts')),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/agent-host/marketplace/skills.ts'),
      ),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/agent-host/marketplace/mcp-discovery.ts'),
      ),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/agent-host/workflow/library.ts'),
      ),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/agent-host/bots/avatar-packs.ts'),
      ),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/host-services/theme-call.ts'),
      ),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/agent-host/marketplace/inspect.ts'),
      ),
    ])
    await verifyUnifiedWizardSmoke({
      MarketAdd: addMod.MarketAdd,
      MarketSkills: skillsMod.MarketSkills,
      LiveSettings: settingsMod.LiveSettings,
      LiveMcpInstall: mcpInstallMod.LiveMcpInstall,
      MarketSkillsService: hostSkillsMod.MarketSkillsService,
      McpDiscoveryService: mcpDiscoveryMod.McpDiscoveryService,
      WorkflowLibrary: workflowMod.WorkflowLibrary,
      AvatarPackStore: avatarMod.AvatarPackStore,
      answerThemeCall: themeCallMod.answerThemeCall,
      inspectGithubToAdd: inspectMod.inspectGithubToAdd,
      inspectLocalPath: inspectMod.inspectLocalPath,
      extractGithubThemeFiles: inspectMod.extractGithubThemeFiles,
      workflowsFile: workflowMod.workflowsFile,
    })
    console.log('Unified wizard isolated disk smoke test passed.')
  } finally {
    await server.close()
  }
}
