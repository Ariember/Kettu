// Run alone with `node native/desktop/preview/live-market-add.test.mjs`.
// Verifies unified Marketplace "+ Add" multi-kind discovery/install (plugins, skills, MCP bundles,
// themes, workflows, avatar packs), invalid-package refusal, unpacked .zip cleanup, and unified
// "Import from your agents" checklist combining MCP servers (via LiveMcpInstall.approve) and Skills.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

export async function verifyLiveMarketAdd({ MarketAdd, managedSkillsForDisk, DEFAULT_SETTINGS }) {
  const profile = await mkdtemp(path.join(tmpdir(), 'gpui-market-add-'))
  let currentSettings = structuredClone(DEFAULT_SETTINGS)
  let writeQueue = Promise.resolve()
  const themeServiceCalls = []
  let themeGeneration = 3

  const settings = {
    snapshot: () => currentSettings,
    async readTrustedSnapshot() {
      await writeQueue
      return currentSettings
    },
    mutate(transform) {
      const run = writeQueue.then(async () => {
        const next = transform(currentSettings)
        managedSkillsForDisk(next)
        currentSettings = next
      })
      writeQueue = run.catch(() => {})
      return run
    },
    themes: {
      async handle(data) {
        themeServiceCalls.push(data)
        if (data.action === 'themeState') {
          assert.equal(
            Object.hasOwn(data, 'icons'),
            false,
            'themeState must not overwrite registered iconNames',
          )
          themeGeneration += 1
          return { manifest: { generation: themeGeneration } }
        }
        if (data.action === 'themeReplace') {
          assert.equal(data.confirmed, true)
          assert.equal(data.generation, themeGeneration)
          return { manifest: { generation: themeGeneration + 1 } }
        }
        throw new Error(`Unexpected theme action: ${data.action}`)
      },
    },
  }

  const rpcCalls = []
  const approvedMcps = []
  const mcpInstaller = {
    async approve(expected, run) {
      approvedMcps.push(expected)
      return await run()
    },
  }

  const localRoot = path.join(profile, 'bundle-drop')
  const localPluginDir = path.join(localRoot, 'my-plugin')
  const localSkillDir = path.join(localRoot, 'my-skill')
  const localMcpbFile = path.join(localRoot, 'demo.mcpb')
  const localThemeDir = path.join(localRoot, 'solar-theme')
  const localWorkflowFile = path.join(localRoot, 'review.yaml')
  const localAvatarDir = path.join(localRoot, 'fox-avatars')
  const localServerJsonDir = path.join(localRoot, 'local-server')
  await mkdir(localServerJsonDir, { recursive: true })
  await writeFile(
    path.join(localServerJsonDir, 'server.json'),
    JSON.stringify({
      name: 'acme/local-srv',
      version: '1.0.0',
      remotes: [{ type: 'streamable-http', url: 'https://mcp.local-srv.example/sse' }],
    }),
  )
  const themeConflictToken = '11111111-1111-4111-8111-111111111111'
  let localThemeCallCount = 0
  const extSkillCleanDir = path.join(profile, 'claude-skills', 'clean-helper')
  const extSkillConflictDir = path.join(profile, 'claude-skills', 'dup-skill')
  const extSkillUnnamedDir = path.join(profile, 'claude-skills', '中文技能')

  const port = {
    async request(method, params) {
      rpcCalls.push([method, params])
      switch (method) {
        case 'agents.list':
          return [
            { id: 'claude-code', name: 'Claude Code', disabled: false },
            { id: 'codex', name: 'Codex', disabled: false },
          ]
        case 'market.inspectGithub':
          return {
            owner: 'acme',
            repo: 'everything',
            ref: 'main',
            commit: 'a'.repeat(40),
            rootPath: '',
            canonicalUrl: 'https://github.com/acme/everything',
            items: [
              {
                key: 'agent-plugin:plugins/jira',
                kind: 'agent-plugin',
                name: 'Jira Helper',
                slug: 'jira-helper',
                version: '1.0.0',
                description: 'Jira tools',
                subpath: 'plugins/jira',
                githubUrl: 'https://github.com/acme/everything/tree/main/plugins/jira',
                summary: {
                  script: true,
                  tools: 3,
                  views: 1,
                  permissions: ['network:api.atlassian.com'],
                },
                valid: true,
              },
              {
                key: 'skill:skills/pdf',
                kind: 'skill',
                name: 'pdf',
                slug: 'pdf',
                version: null,
                description: 'PDF skill',
                subpath: 'skills/pdf',
                githubUrl: 'https://github.com/acme/everything/tree/main/skills/pdf',
                valid: true,
              },
              {
                key: 'theme:themes/nord',
                kind: 'theme',
                name: 'Nord',
                slug: 'nord',
                version: '2.0.0',
                description: 'Nord palette',
                subpath: 'themes/nord',
                githubUrl: 'https://github.com/acme/everything/tree/main/themes/nord',
                summary: {
                  format: 2,
                  modes: ['dark', 'light'],
                  options: 2,
                  hasFonts: true,
                  swatch: { bg: '#2e3440', fg: '#eceff4' },
                },
                valid: true,
              },
              {
                key: 'workflow:workflows/triage.yaml',
                kind: 'workflow',
                name: 'Triage PR',
                slug: 'triage-pr',
                version: null,
                description: 'Triages pull requests',
                subpath: 'workflows/triage.yaml',
                githubUrl: 'https://github.com/acme/everything/blob/main/workflows/triage.yaml',
                summary: { steps: 4, waits: 1 },
                valid: true,
              },
              {
                key: 'mcp-server:mcp/linear',
                kind: 'mcp-server',
                name: 'Linear MCP',
                slug: 'linear',
                version: null,
                description: 'Linear MCP endpoint',
                subpath: 'mcp/linear',
                githubUrl: 'https://github.com/acme/everything/tree/main/mcp/linear',
                valid: true,
              },
              {
                key: 'agent-plugin:plugins/broken',
                kind: 'agent-plugin',
                name: 'Broken Plugin',
                slug: 'broken',
                version: null,
                description: 'Invalid manifest',
                subpath: 'plugins/broken',
                githubUrl: 'https://github.com/acme/everything/tree/main/plugins/broken',
                valid: false,
                problem: 'Missing manifest.json',
              },
            ],
          }
        case 'market.inspectLocal':
          return {
            path: params.path,
            isFile: false,
            items: [
              {
                key: 'agent-plugin:my-plugin',
                kind: 'agent-plugin',
                name: 'Local Plugin',
                slug: 'local-plugin',
                version: '0.1.0',
                description: 'Local dev plugin',
                subpath: 'my-plugin',
                localPath: localPluginDir,
                valid: true,
              },
              {
                key: 'skill:my-skill',
                kind: 'skill',
                name: 'Local Skill',
                slug: 'local-skill',
                version: null,
                description: 'Local skill from zip',
                subpath: 'my-skill',
                localPath: localSkillDir,
                unpackedFrom: path.join(localRoot, 'pack.zip'),
                installName: 'local-skill',
                valid: true,
              },
              {
                key: 'mcp-server:demo.mcpb',
                kind: 'mcp-server',
                name: 'Demo Bundle',
                slug: 'demo-bundle',
                version: '1.2.0',
                description: 'MCP bundle archive',
                subpath: 'demo.mcpb',
                localPath: localMcpbFile,
                isFile: true,
                valid: true,
              },
              {
                key: 'theme:solar-theme',
                kind: 'theme',
                name: 'Solar',
                slug: 'solar',
                version: '1.0.0',
                description: 'Warm theme',
                subpath: 'solar-theme',
                localPath: localThemeDir,
                valid: true,
              },
              {
                key: 'workflow:review.yaml',
                kind: 'workflow',
                name: 'Code Review',
                slug: 'code-review',
                version: null,
                description: 'Reviews diffs',
                subpath: 'review.yaml',
                localPath: localWorkflowFile,
                isFile: true,
                workflowText: 'name: Code Review\nsteps:\n  - id: s1\n',
                summary: { steps: 1, waits: 0 },
                valid: true,
              },
              {
                key: 'avatar-pack:fox-avatars',
                kind: 'avatar-pack',
                name: 'Fox Pack',
                slug: 'fox-pack',
                version: '1.0.0',
                description: 'Avatar pack',
                subpath: 'fox-avatars',
                localPath: localAvatarDir,
                valid: true,
              },
              {
                key: 'mcp-server:local-server',
                kind: 'mcp-server',
                name: 'Local Server',
                slug: 'local-server',
                version: '1.0.0',
                description: 'Local server.json',
                subpath: 'local-server',
                localPath: localServerJsonDir,
                isFile: false,
                valid: true,
              },
            ],
          }
        case 'market.releaseLocal':
          return undefined
        case 'market.installGithubTheme':
          return { status: 'installed', id: 'theme-nord' }
        case 'market.installLocalTheme':
          localThemeCallCount += 1
          if (localThemeCallCount === 1) {
            return {
              status: 'conflict',
              token: themeConflictToken,
              name: 'Solar',
              installedName: 'Solar',
            }
          }
          if (localThemeCallCount === 2) {
            return {
              status: 'failed',
              file: 'theme.json',
              error: { code: 'newer-kettu', version: '9.0.0', file: 'theme.json', line: 1 },
            }
          }
          return { status: 'cancelled' }
        case 'workflows.add':
          return { id: `wf-${params.kind}`, name: params.name ?? 'Triage PR' }
        case 'avatarPacks.installFolder':
          return { ok: true, pack: { id: 'pack-fox', name: 'Fox Pack' } }
        case 'market.discoverMcp':
          return {
            servers: [
              {
                id: 'disc-linear',
                name: 'linear',
                spec: {
                  type: 'http',
                  transport: 'streamable-http',
                  url: 'https://mcp.linear.app',
                  headers: [],
                },
                sources: [{ agentId: 'claude-code', scope: 'user', path: '/Users/a/.claude.json' }],
                existing: [],
                differentKeys: [],
                nameConflict: false,
              },
              {
                id: 'disc-conflict',
                name: 'github',
                spec: { type: 'stdio', command: 'npx', args: ['-y', '@github/mcp'], env: [] },
                sources: [{ agentId: 'codex', scope: 'user', path: '/Users/a/.codex/config.toml' }],
                existing: [],
                differentKeys: ['GITHUB_TOKEN'],
                nameConflict: false,
              },
            ],
            errors: [
              {
                source: {
                  agentId: 'claude-code',
                  path: '/Users/a/.claude/broken.json',
                },
                reason: 'invalid-json',
                line: 7,
              },
            ],
          }
        case 'market.skills':
          return {
            catalog: [],
            own: [
              {
                agentId: 'claude-code',
                name: 'clean-helper',
                description: 'Clean helper skill',
                path: path.join(extSkillCleanDir, 'SKILL.md'),
                enabled: true,
                plugin: null,
              },
              {
                agentId: 'codex',
                name: 'dup-skill',
                description: 'Will conflict on import',
                path: path.join(extSkillConflictDir, 'SKILL.md'),
                enabled: true,
                plugin: null,
              },
              {
                agentId: 'claude-code',
                name: '中文技能',
                description: 'Needs ASCII skill name',
                path: path.join(extSkillUnnamedDir, 'SKILL.md'),
                enabled: true,
                plugin: null,
              },
              {
                agentId: 'claude-code',
                name: 'plugin-skip',
                description: 'Owned by plugin',
                path: path.join(profile, 'plugin-skip', 'SKILL.md'),
                enabled: true,
                plugin: 'some-plugin',
              },
            ],
            error: null,
            repositories: [],
            builtIn: [],
          }
        case 'market.importMcp':
          return params.choices.map((c) => `manual:00000000-0000-4000-8000-000000000001:${c.name}`)
        case 'market.importExternalSkill':
          if (params.path.includes('dup-skill')) {
            return {
              status: 'conflict',
              existing: {
                id: 'local:existing',
                name: 'dup-skill',
                origin: '/old',
                description: '',
                skillMd: '',
              },
              incoming: { name: 'dup-skill', description: '', path: params.path, skillMd: '' },
            }
          }
          return {
            status: 'imported',
            skill: {
              id: 'local:11111111-1111-4111-8111-111111111111',
              name: 'clean-helper',
              description: 'Clean helper skill',
              source: 'local',
              origin: extSkillCleanDir,
              version: null,
              agents: 'all',
              on: true,
            },
          }
        default:
          throw new Error(`Unexpected RPC: ${method}`)
      }
    },
  }

  const ctx = {
    port,
    profile,
    locale: () => 'en',
    cloud: () => true,
    marketplaceCatalog: () => true,
    emit: () => {},
  }

  try {
    const svc = new MarketAdd(ctx, settings, mcpInstaller)

    // 1. Unified GitHub inspection returns all asset kinds and disables invalid packages.
    const gh = await svc.handle(0, 1, { action: 'add.inspectGithub', url: 'acme/everything' })
    assert.equal(gh.action, 'add.inspectGithub')
    assert.equal(gh.items.length, 6)
    const kinds = gh.items.map((i) => i.kind)
    assert.deepEqual(kinds, [
      'agent-plugin',
      'skill',
      'theme',
      'workflow',
      'mcp-server',
      'agent-plugin',
    ])
    const broken = gh.items[5]
    assert.equal(broken.valid, false)
    assert.equal(broken.handle, null)
    assert.equal(broken.problem, 'Missing manifest.json')

    const ghWorkflow = gh.items.find((i) => i.kind === 'workflow')
    const addedGhWf = await svc.handle(0, 2, {
      action: 'add.installWorkflow',
      handle: ghWorkflow.handle,
    })
    assert.equal(addedGhWf.id, 'wf-url')

    const ghTheme = gh.items.find((i) => i.kind === 'theme')
    const addedGhTheme = await svc.handle(0, 201, {
      action: 'add.installTheme',
      handle: ghTheme.handle,
      use: true,
    })
    assert.equal(addedGhTheme.status, 'installed')
    assert.equal(addedGhTheme.id, 'theme-nord')

    // Accepts upstream GitHub URL variants: github.com/owner/repo, /releases/tag/..., /blob/...
    const ghNoScheme = await svc.handle(0, 202, {
      action: 'add.inspectGithub',
      url: 'github.com/acme/everything',
    })
    assert.equal(ghNoScheme.items.length, 6)
    const ghReleaseTag = await svc.handle(0, 203, {
      action: 'add.inspectGithub',
      url: 'https://github.com/acme/everything/releases/tag/v1.2.3',
    })
    assert.equal(ghReleaseTag.items.length, 6)
    const ghBlob = await svc.handle(0, 204, {
      action: 'add.inspectGithub',
      url: 'https://github.com/acme/everything/blob/main/workflows/triage.yaml',
    })
    assert.equal(ghBlob.items.length, 6)

    // 2. Unified Local inspection returns plugins, skills, .mcpb bundles, server.json, themes, workflows, avatar packs.
    const local = await svc.handle(0, 3, { action: 'add.inspectLocal', path: localRoot })
    assert.equal(local.items.length, 7)
    const mcpb = local.items.find((i) => i.kind === 'mcp-server' && i.isMcpb)
    assert.equal(mcpb.isMcpb, true)
    const localSrv = local.items.find((i) => i.kind === 'mcp-server' && !i.isMcpb)
    const preparedSrv = await svc.handle(0, 301, {
      action: 'add.prepareLocalMcp',
      handle: localSrv.handle,
    })
    assert.equal(preparedSrv.pasteText, 'https://mcp.local-srv.example/sse')

    const localTheme = local.items.find((i) => i.kind === 'theme')
    const conflictTheme = await svc.handle(0, 302, {
      action: 'add.installTheme',
      handle: localTheme.handle,
      use: true,
    })
    assert.equal(conflictTheme.status, 'conflict')
    assert.equal(conflictTheme.token, themeConflictToken)
    assert.equal(conflictTheme.canReplace, true)

    const replacedTheme = await svc.handle(0, 303, {
      action: 'add.replaceTheme',
      token: themeConflictToken,
    })
    assert.equal(replacedTheme.status, 'installed')
    assert.equal(replacedTheme.name, 'Solar')
    assert.equal(themeServiceCalls.length, 2)
    await assert.rejects(
      () => svc.handle(0, 304, { action: 'add.replaceTheme', token: themeConflictToken }),
      { code: 'not_found' },
      'replace token is one-shot',
    )

    const failedTheme = await svc.handle(0, 305, {
      action: 'add.installTheme',
      handle: localTheme.handle,
    })
    assert.equal(failedTheme.status, 'failed')
    assert.equal(failedTheme.issue, 'newer-kettu')
    assert.equal(failedTheme.requiredVersion, '9.0.0')

    const cancelledTheme = await svc.handle(0, 306, {
      action: 'add.installTheme',
      handle: localTheme.handle,
    })
    assert.equal(cancelledTheme.status, 'cancelled')
    assert.equal(cancelledTheme.name, 'Solar')

    const localWf = local.items.find((i) => i.kind === 'workflow')
    assert.equal('workflowText' in localWf, false, 'workflowText stays staged server-side')
    const addedLocalWf = await svc.handle(0, 4, {
      action: 'add.installWorkflow',
      handle: localWf.handle,
    })
    assert.equal(addedLocalWf.id, 'wf-file')

    const localAv = local.items.find((i) => i.kind === 'avatar-pack')
    const addedAv = await svc.handle(0, 5, {
      action: 'add.installAvatarPack',
      handle: localAv.handle,
    })
    assert.equal(addedAv.ok, true)
    assert.equal(addedAv.packId, 'pack-fox')

    // Release unpacked .zip copy cleanly.
    await svc.handle(0, 6, { action: 'add.releaseLocal' })
    assert.ok(
      rpcCalls.some(([m, p]) => m === 'market.releaseLocal' && p.path === localSkillDir),
      'releaseLocal cleans up unpacked zip copy',
    )

    // 3. Unified "Import from your agents" scan & apply combines MCP servers + Skills.
    const scan = await svc.handle(0, 7, { action: 'add.importAgentsScan' })
    assert.equal(scan.canEdit, true)
    assert.equal(scan.mcp.length, 2)
    assert.equal(scan.mcp[0].needsReview, false)
    assert.ok(scan.mcp[0].handle)
    assert.equal(scan.mcp[1].needsReview, true)
    assert.equal(scan.mcp[1].handle, null)
    assert.equal(scan.skills.length, 3, 'plugin-owned skill excluded')
    assert.equal(scan.fileErrors.length, 1)
    assert.equal(scan.fileErrors[0].agentId, 'claude-code')
    assert.match(scan.fileErrors[0].message, /Invalid JSON.*line 7/)

    const cleanSkill = scan.skills.find((s) => s.name === 'clean-helper')
    const dupSkill = scan.skills.find((s) => s.name === 'dup-skill')
    const unnamedSkill = scan.skills.find((s) => s.name === '中文技能')
    assert.equal(unnamedSkill.needsName, true)

    const applied = await svc.handle(0, 8, {
      action: 'add.importAgentsApply',
      mcpHandles: [scan.mcp[0].handle],
      skillHandles: [cleanSkill.handle, dupSkill.handle, unnamedSkill.handle],
    })
    assert.equal(applied.importedMcpCount, 1)
    assert.equal(approvedMcps.length, 1, 'local MCP import passes through LiveMcpInstall.approve')
    assert.equal(approvedMcps[0].name, 'linear')
    assert.equal(applied.importedSkillCount, 1)
    assert.equal(applied.failedCount, 0)
    assert.deepEqual(
      applied.askFolders.sort(),
      [extSkillConflictDir, extSkillUnnamedDir].sort(),
      'conflict and unnamed skills are handed off to askFolders without failing clean imports',
    )
    assert.equal(
      settings.snapshot().marketplace.skills.find((s) => s.name === 'clean-helper')?.origin,
      extSkillCleanDir,
      'imported external skill persists its real local folder origin',
    )

    // 4. Validation & replay guards.
    await assert.rejects(
      () =>
        svc.handle(0, 9, {
          action: 'add.importAgentsApply',
          mcpHandles: [scan.mcp[0].handle],
        }),
      { code: 'conflict' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 10, {
          action: 'add.inspectGithub',
          url: 'https://evil.example/repo',
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 101, {
          action: 'add.inspectGithub',
          url: 'https://user:secret@github.com/acme/everything',
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 11, {
          action: 'add.inspectLocal',
          path: 'relative/path',
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 12, {
          action: 'add.releaseLocal',
          extra: true,
        }),
      { code: 'unexpected_field' },
    )

    // 5. Paired remote host support via remoteAdmin (no local settings or mcpInstaller).
    let remoteSkills = []
    let remoteFallbackUsed = false
    const remoteAdmin = {
      async getSettings() {
        return { marketplace: { skills: remoteSkills } }
      },
      async updateSettings(patch) {
        if (patch.marketplace?.skillsEdit) {
          remoteFallbackUsed = true
          throw new Error('Unknown setting "marketplace.skillsEdit"')
        }
        remoteSkills = patch.marketplace?.skills ?? remoteSkills
        return { marketplace: { skills: remoteSkills } }
      },
    }
    const remoteSvc = new MarketAdd(ctx, undefined, undefined, remoteAdmin)
    const remoteScan = await remoteSvc.handle(0, 121, { action: 'add.importAgentsScan' })
    assert.equal(remoteScan.canEdit, true)
    const remoteCleanSkill = remoteScan.skills.find((s) => s.name === 'clean-helper')
    const remoteApplied = await remoteSvc.handle(0, 122, {
      action: 'add.importAgentsApply',
      mcpHandles: [remoteScan.mcp[0].handle],
      skillHandles: [remoteCleanSkill.handle],
    })
    assert.equal(remoteApplied.importedMcpCount, 1)
    assert.equal(remoteApplied.importedSkillCount, 1)
    assert.equal(remoteFallbackUsed, true, 'remote falls back when skillsEdit is unsupported')
    assert.equal(remoteSkills.length, 1)
    assert.equal(remoteSkills[0].name, 'clean-helper')
    await remoteSvc.close()

    await svc.close()
    await assert.rejects(() => svc.handle(0, 13, { action: 'add.importAgentsScan' }), {
      code: 'request_failed',
    })
  } finally {
    await rm(profile, { recursive: true, force: true }).catch(() => {})
  }
}

if (import.meta.main) {
  const { createServer } = await import('vite')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const [addMod, keptMod, sharedSettingsMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-add.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-kept-skills.ts')),
      server.ssrLoadModule(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts')),
    ])
    await verifyLiveMarketAdd({
      MarketAdd: addMod.MarketAdd,
      managedSkillsForDisk: keptMod.managedSkillsForDisk,
      DEFAULT_SETTINGS: sharedSettingsMod.DEFAULT_SETTINGS,
    })
    console.log('Live market add checks passed.')
  } finally {
    await server.close()
  }
}
