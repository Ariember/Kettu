// Run alone with `node native/desktop/preview/live-market-skills.test.mjs`.
// Verifies MarketSkills full lifecycle: catalog/community/local/GitHub/external installs,
// confirmation boundaries, live-kept-skills disk invariants, terminal sync, updates,
// rollbacks, reload, uninstall+undo, and strict input/error isolation.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

export async function verifyLiveMarketSkills({
  MarketSkills,
  managedSkillsForDisk,
  restoreManagedSkills,
  DEFAULT_SETTINGS,
  PreviewError,
}) {
  const profile = await mkdtemp(path.join(tmpdir(), 'gpui-market-skills-'))
  const applied = []
  let currentSettings = structuredClone(DEFAULT_SETTINGS)
  let writeQueue = Promise.resolve()
  const settings = {
    snapshot: () => currentSettings,
    trustedSnapshot: () => currentSettings,
    async readTrustedSnapshot() {
      await writeQueue
      return currentSettings
    },
    mutate(transform) {
      const run = writeQueue.then(async () => {
        const next = transform(currentSettings)
        managedSkillsForDisk(next)
        currentSettings = next
        applied.push(next)
      })
      writeQueue = run.catch(() => {})
      return run
    },
    changeInstalledSkill(update) {
      const run = writeQueue.then(async () => {
        const next = await update(currentSettings)
        managedSkillsForDisk(next)
        currentSettings = next
        applied.push(next)
      })
      writeQueue = run.catch(() => {})
      return run
    },
    applyPluginMarketplaceEdit(edit) {
      return this.mutate((current) => ({
        ...current,
        marketplace: {
          ...current.marketplace,
          skills: [...current.marketplace.skills, ...(edit.skillsEdit?.put ?? [])],
        },
      }))
    },
  }
  const rpcCalls = []
  const emitted = []
  let cloudEnabled = true

  const officialCommit = 'a'.repeat(40)
  const nextCommit = 'b'.repeat(40)
  const githubCommit = 'c'.repeat(40)
  const listingId = 'abcdefgh23'
  const officialListingId = 'zyxwvuts76'
  const localFolderA = path.join(profile, 'source-a')
  const localFolderB = path.join(profile, 'source-b')
  const extFolder = path.join(profile, 'external-claude', 'my-ext-skill')

  const catalogEntries = [
    {
      id: 'anthropics/skills:pdf',
      name: 'pdf',
      description: 'Extract and edit PDFs cleanly.',
      publisher: 'Anthropic',
      official: true,
      trust: 'official',
      category: 'documents',
      repository: 'https://github.com/anthropics/skills',
      path: 'skills/pdf',
      version: officialCommit,
      license: 'MIT',
      allowedTools: [],
    },
    {
      id: 'acme/tools:shell-runner',
      name: 'shell-runner',
      description: 'Runs shell helper commands.',
      publisher: 'Acme',
      official: false,
      trust: 'community',
      category: 'development',
      repository: 'https://github.com/acme/tools',
      path: 'skills/shell-runner',
      version: officialCommit,
      license: 'Apache-2.0',
      allowedTools: ['Bash(git:*)'],
    },
  ]

  let terminalRows = [
    {
      agentId: 'claude-code',
      dir: '/Users/alice/.claude/skills',
      on: false,
      syncedCount: 0,
      conflicts: [],
      error: null,
    },
    {
      agentId: 'codex',
      dir: '/Users/alice/.agents/skills',
      on: true,
      syncedCount: 1,
      conflicts: ['existing-user-skill'],
      error: null,
    },
  ]

  let recentUpdates = []
  let localConflictExisting = null
  let catalogVersion = officialCommit
  let restoreCalls = 0
  let samplePluginEnabled = false
  let customSkillFilesOverride = null
  const syncDigest = 'sha256-new-tools-digest-1234'

  const port = {
    async request(method, params) {
      rpcCalls.push([method, params])
      switch (method) {
        case 'plugins.list':
          return {
            plugins: [
              {
                id: 'p0123456789ab',
                enabled: samplePluginEnabled,
                contents: {
                  name: 'sample',
                  title: 'Sample Pack',
                  titles: { zh: '示例插件包' },
                },
              },
            ],
          }
        case 'agents.list':
          return [
            { id: 'claude-code', name: 'Claude Code', disabled: false },
            { id: 'codex', name: 'Codex', disabled: false },
            { id: 'fake-agent', name: 'Fake', disabled: false },
          ]
        case 'market.skills':
          return {
            catalog: catalogEntries,
            own: [
              {
                agentId: 'claude-code',
                name: 'my-ext-skill',
                description: 'External skill from Claude folder.',
                path: path.join(extFolder, 'SKILL.md'),
                enabled: true,
                plugin: null,
              },
              {
                agentId: 'claude-code',
                name: 'plugin-own-skip',
                description: 'Should be skipped because plugin-owned.',
                path: '/Users/alice/.claude/plugins/p/skills/plugin-own-skip/SKILL.md',
                enabled: true,
                plugin: 'some-plugin',
              },
            ],
            error: null,
            repositories: [],
            builtIn: [],
          }
        case 'market.skillRepository':
          return {
            repository: {
              id: params.id,
              publisher: 'Anthropic',
              trust: 'official',
              url: `https://github.com/${params.id}`,
              read: true,
              error: null,
            },
            skills: catalogEntries.filter((c) => c.id.startsWith(`${params.id}:`)),
          }
        case 'market.builtinSkills':
          return {
            skills: [
              {
                name: 'kettu-artifacts',
                description: 'Create rich artifacts.',
                enabled: true,
                group: 'artifacts',
                skillMd: '---\nname: kettu-artifacts\n---\n# Artifacts',
                files: [{ path: 'SKILL.md', size: 42 }],
              },
              {
                name: 'kettu-browser',
                description: 'Control built-in browser.',
                enabled: false,
                group: 'browser',
                disabledByGroup: true,
                skillMd: '# Browser',
                files: [{ path: 'SKILL.md', size: 9 }],
              },
            ],
          }
        case 'market.skillFiles':
          if (customSkillFilesOverride && customSkillFilesOverride.id === params.id) {
            return customSkillFilesOverride.payload
          }
          return {
            name: params.id,
            description: 'Skill details',
            skillMd: '---\nname: pdf\ndescription: PDF tools\n---\n\n# Usage\nUse cleanly.',
            files: [
              { path: 'SKILL.md', size: 64 },
              { path: 'scripts/run.py', size: 256 },
            ],
          }
        case 'market.skillTerminal':
          return terminalRows
        case 'market.setSkillTerminal':
          terminalRows = terminalRows.map((row) =>
            row.agentId === params.agentId
              ? { ...row, on: params.on, syncedCount: params.on ? 2 : 0 }
              : row,
          )
          return terminalRows
        case 'market.skillUsage': {
          const now = Date.now()
          const old = now - 35 * 24 * 60 * 60 * 1000
          return {
            trackedSince: now,
            usage: {
              'anthropics/skills:pdf': {
                lastUsedAt: old,
                firstSeenAt: old,
                disabledAt: null,
              },
            },
            recentUpdates,
          }
        }
        case 'market.communityInstalled':
          return { standings: {} }
        case 'market.communityListing':
          if (params.id === listingId) {
            return {
              state: 'listed',
              listing: {
                id: listingId,
                handle: 'alice',
                slug: 'review-helper',
                name: 'Review Helper',
                description: 'Community review skill',
                about: 'Detailed about markdown',
                kind: 'skill',
                official: false,
                version: '1.2.0',
                license: 'MIT',
                visibility: 'public',
                installable: true,
                updatedAt: '2026-12-01T00:00:00Z',
              },
            }
          }
          if (params.id === officialListingId) {
            return {
              state: 'listed',
              listing: {
                id: officialListingId,
                handle: 'kettu',
                slug: 'official-guide',
                name: 'Official Guide',
                description: 'Official Kettu skill',
                kind: 'skill',
                official: true,
                version: '2.0.0',
                visibility: 'public',
                installable: true,
                updatedAt: '2026-12-01T00:00:00Z',
              },
            }
          }
          return { state: 'gone' }
        case 'market.addSkill': {
          const src = params.source
          if (src.kind === 'catalog') {
            const ver = catalogVersion
            const name = src.id.split(':')[1]
            const repo = src.id.split(':')[0]
            if (ver !== officialCommit) {
              recentUpdates = [
                {
                  id: src.id,
                  name,
                  fromVersion: officialCommit,
                  toVersion: ver,
                  updatedAt: Date.now(),
                },
              ]
            }
            return {
              id: src.id,
              name,
              description: 'Catalog skill',
              source: 'catalog',
              origin: `https://github.com/${repo}`,
              version: ver,
              agents: 'all',
              on: true,
            }
          }
          if (src.kind === 'kettu') {
            const slug = src.id === officialListingId ? 'official-guide' : 'review-helper'
            return {
              id: `kettu:${src.id}`,
              name: slug,
              description: 'Community skill',
              source: 'kettu',
              origin:
                src.id === officialListingId ? '@kettu/official-guide' : '@alice/review-helper',
              version: src.id === officialListingId ? '2.0.0' : '1.2.0',
              agents: 'all',
              on: true,
            }
          }
          if (src.kind === 'github') {
            return {
              id: 'github:octocat/skills/lint',
              name: 'lint',
              description: 'Lint helper',
              source: 'github',
              origin: 'https://github.com/octocat/skills/tree/main/lint',
              version: githubCommit,
              agents: 'all',
              on: true,
            }
          }
          if (src.kind === 'local') {
            const name = path
              .basename(src.path)
              .replace(/[^a-z0-9-]/gi, '-')
              .toLowerCase()
            return {
              id: 'local:11111111-1111-4111-8111-111111111111',
              name,
              description: 'Local skill',
              source: 'local',
              origin: src.path,
              version: null,
              agents: 'all',
              on: true,
            }
          }
          return assert.fail(`Unexpected addSkill source: ${JSON.stringify(src)}`)
        }
        case 'market.inspectGithub':
          return {
            owner: 'octocat',
            repo: 'skills',
            ref: 'main',
            commit: githubCommit,
            rootPath: '',
            canonicalUrl: 'https://github.com/octocat/skills',
            items: [
              {
                key: 'skill:lint',
                kind: 'skill',
                name: 'lint',
                slug: 'lint',
                version: githubCommit,
                description: 'Lint skill',
                subpath: 'lint',
                githubUrl: 'https://github.com/octocat/skills/tree/main/lint',
                valid: true,
              },
              {
                key: 'theme:dark',
                kind: 'theme',
                name: 'Dark Theme',
                version: '1.0.0',
                description: 'Ignored non-skill',
                subpath: 'theme',
                valid: true,
              },
            ],
          }
        case 'market.inspectLocal':
          return {
            path: params.path,
            isFile: false,
            items:
              params.path === profile
                ? [
                    {
                      key: 'skill:a',
                      kind: 'skill',
                      name: 'source-a',
                      localPath: localFolderA,
                      valid: true,
                      subpath: 'source-a',
                      version: null,
                      description: 'A',
                    },
                    {
                      key: 'skill:b',
                      kind: 'skill',
                      name: 'source-b',
                      localPath: localFolderB,
                      valid: true,
                      subpath: 'source-b',
                      version: null,
                      description: 'B',
                    },
                  ]
                : [
                    {
                      key: 'skill:one',
                      kind: 'skill',
                      name: 'source-a',
                      localPath: params.path,
                      valid: true,
                      subpath: '',
                      version: null,
                      description: 'Single',
                    },
                  ],
          }
        case 'market.previewLocalSkill': {
          const base = path
            .basename(params.path)
            .replace(/[^a-z0-9-]/gi, '-')
            .toLowerCase()
          const isConflict = localConflictExisting && base === localConflictExisting.name
          return {
            path: params.path,
            name: base,
            description: `Preview for ${base}`,
            license: 'MIT',
            allowedTools: base === 'source-a' ? ['Read'] : [],
            skillMd: `---\nname: ${base}\n---\n# ${base}`,
            files: [{ path: 'SKILL.md', size: 32 }],
            conflict: isConflict ? localConflictExisting : null,
          }
        }
        case 'market.importExternalSkill': {
          const base = path
            .basename(params.path)
            .replace(/[^a-z0-9-]/gi, '-')
            .toLowerCase()
          const finalName = params.conflict === 'rename' ? (params.newName ?? `${base}-2`) : base
          if (
            params.conflict === 'check' &&
            localConflictExisting &&
            base === localConflictExisting.name
          ) {
            return {
              status: 'conflict',
              existing: localConflictExisting,
              incoming: {
                name: base,
                description: `Incoming ${base}`,
                path: params.path,
                skillMd: `# incoming ${base}`,
              },
            }
          }
          return {
            status: 'imported',
            ...(params.conflict === 'replace' && localConflictExisting
              ? { replacedId: localConflictExisting.id }
              : {}),
            skill: {
              id:
                params.conflict === 'replace' && localConflictExisting
                  ? localConflictExisting.id
                  : 'local:22222222-2222-4222-8222-222222222222',
              name: finalName,
              description: `Imported ${finalName}`,
              source: 'local',
              origin: params.path,
              version: null,
              agents: params.agents ?? 'all',
              on: true,
            },
          }
        }
        case 'market.checkSkillUpdates':
          return {
            updates: {
              'anthropics/skills:pdf': {
                id: 'anthropics/skills:pdf',
                current: officialCommit,
                latest: nextCommit,
                hasUpdate: true,
              },
            },
          }
        case 'market.reloadSkill': {
          const cur = settings.snapshot().marketplace.skills.find((s) => s.id === params.id)
          return { ...cur, description: 'Reloaded description' }
        }
        case 'market.rollBackSkill': {
          const cur = settings.snapshot().marketplace.skills.find((s) => s.id === params.id)
          recentUpdates = []
          return { ...cur, version: officialCommit }
        }
        case 'market.localSkillSources': {
          const localSkills = settings
            .snapshot()
            .marketplace.skills.filter((s) => s.source === 'local')
          const sources = {}
          for (const skill of localSkills) {
            if (!params?.ids || params.ids.includes(skill.id)) {
              sources[skill.id] = { state: 'changed' }
            }
          }
          return { sources }
        }
        case 'market.syncLocalSkills': {
          const results = params.items.map((item) =>
            item.confirmed === syncDigest
              ? { id: item.id, status: 'synced' }
              : {
                  id: item.id,
                  status: 'confirm',
                  tools: ['Bash(npm:*)'],
                  digest: syncDigest,
                },
          )
          return { results }
        }
        case 'market.restoreSkill': {
          restoreCalls++
          return {
            id: params.id,
            name: 'pdf',
            description: 'Restored from host grace copy',
            source: 'catalog',
            origin: 'https://github.com/anthropics/skills',
            version: officialCommit,
            agents: 'all',
            on: true,
          }
        }
        default:
          assert.fail(`Unexpected RPC: ${method}`)
      }
    },
  }

  const ctx = {
    profile,
    port,
    locale: () => 'en',
    cloud: () => cloudEnabled,
    emit: (id, data) => emitted.push([id, data]),
  }

  try {
    const svc = new MarketSkills(ctx, settings)

    // 1. Strict wire validation: rejects unknown actions, extra fields, fake-agent, bad URLs.
    await assert.rejects(() => svc.handle(0, 1, { action: 'other.op' }), {
      code: 'invalid_request',
    })
    await assert.rejects(() => svc.handle(0, 1, { action: 'skills.state', extra: true }), {
      code: 'unexpected_field',
    })
    await assert.rejects(
      () =>
        svc.handle(0, 1, {
          action: 'skills.setAgents',
          skillId: 'anthropics/skills:pdf',
          agents: ['fake-agent'],
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 1, { action: 'skills.inspectGithub', url: 'https://evil.example/foo/bar' }),
      { code: 'invalid_request' },
    )

    // 2. Initial state loads builtin, external ("Found elsewhere"), terminal rows, and agents (excluding fake-agent).
    const initial = await svc.handle(0, 2, { action: 'skills.state' })
    assert.equal(initial.action, 'skills.state')
    assert.equal(initial.canEdit, true)
    assert.equal(initial.builtin.length, 2)
    assert.equal(initial.external.length, 1)
    assert.equal(initial.external[0].name, 'my-ext-skill')
    assert.match(initial.external[0].handle, /^extskill_[0-9a-f]{32}$/)
    assert.ok(initial.external[0].folderShort.endsWith('external-claude'))
    assert.equal(initial.terminal.length, 2)
    assert.equal(initial.terminal[0].dirShort, '~/.claude/skills')
    assert.deepEqual(
      initial.agents.map((a) => a.id),
      ['claude-code', 'codex'],
    )

    // 3. Catalog detail & upstream confirmation boundaries:
    //    - Official zero-tool catalog skill installs immediately without confirm.
    //    - Community / allowed-tools catalog skill returns status:'confirm' unless confirm:true.
    const officialDetail = await svc.handle(0, 3, {
      action: 'skills.detail',
      kind: 'catalog',
      id: 'anthropics/skills:pdf',
    })
    assert.equal(officialDetail.asksBeforeInstall, false)
    assert.equal(officialDetail.canInstall, true)
    assert.equal(officialDetail.markdown, '# Usage\nUse cleanly.')

    const officialInstall = await svc.handle(0, 4, {
      action: 'skills.installCatalog',
      skillId: 'anthropics/skills:pdf',
    })
    assert.equal(officialInstall.status, 'installed')
    assert.equal(officialInstall.skill.id, 'anthropics/skills:pdf')
    assert.equal(officialInstall.skill.agents, 'all')

    const riskyCatalog = await svc.handle(0, 5, {
      action: 'skills.installCatalog',
      skillId: 'acme/tools:shell-runner',
    })
    assert.equal(riskyCatalog.status, 'confirm')
    assert.deepEqual(riskyCatalog.confirmRequest.allowedTools, ['Bash(git:*)'])

    const riskyInstalled = await svc.handle(0, 6, {
      action: 'skills.installCatalog',
      skillId: 'acme/tools:shell-runner',
      agents: ['claude-code'],
      confirm: true,
    })
    assert.equal(riskyInstalled.status, 'installed')
    assert.deepEqual(riskyInstalled.skill.agents, ['claude-code'])

    // 4. Community skill install: official direct vs third-party requires confirm, respects cloud flag.
    const thirdPartyConfirm = await svc.handle(0, 7, {
      action: 'skills.installCommunity',
      listingId,
    })
    assert.equal(thirdPartyConfirm.status, 'confirm')
    assert.equal(thirdPartyConfirm.confirmRequest.sourceLabel, '@alice/review-helper')

    const thirdPartyInstalled = await svc.handle(0, 8, {
      action: 'skills.installCommunity',
      listingId,
      confirm: true,
    })
    assert.equal(thirdPartyInstalled.status, 'installed')
    assert.equal(thirdPartyInstalled.skill.id, `kettu:${listingId}`)

    const officialComm = await svc.handle(0, 9, {
      action: 'skills.installCommunity',
      listingId: officialListingId,
    })
    assert.equal(officialComm.status, 'installed')

    cloudEnabled = false
    await assert.rejects(
      () => svc.handle(0, 10, { action: 'skills.installCommunity', listingId }),
      { code: 'operation_restricted' },
    )
    cloudEnabled = true

    // 5. GitHub inspect & install (always requires confirm:true).
    const ghInspect = await svc.handle(0, 11, {
      action: 'skills.inspectGithub',
      url: 'octocat/skills',
    })
    assert.equal(ghInspect.items.length, 1)
    assert.equal(ghInspect.otherKindsCount, 1)
    assert.equal(ghInspect.items[0].name, 'lint')

    const ghNeedsConfirm = await svc.handle(0, 12, {
      action: 'skills.installGithub',
      url: ghInspect.items[0].githubUrl,
      confirm: false,
    })
    assert.equal(ghNeedsConfirm.status, 'confirm')

    const ghInstalled = await svc.handle(0, 13, {
      action: 'skills.installGithub',
      url: ghInspect.items[0].githubUrl,
      agents: ['codex'],
      confirm: true,
    })
    assert.equal(ghInstalled.status, 'installed')
    assert.equal(ghInstalled.skill.source, 'github')

    // 6. Local folder inspect (batch) & install persists normalized managed origin (live-kept-skills!).
    const localInspect = await svc.handle(0, 14, {
      action: 'skills.inspectLocal',
      path: profile,
    })
    assert.equal(localInspect.readyCount, 2)
    assert.deepEqual(localInspect.uniqueAllowedTools, ['Read'])

    // Direct multi-folder preview (used when unified Add wizard hands off selected skill folders).
    const directFoldersInspect = await svc.handle(0, 141, {
      action: 'skills.inspectLocal',
      folders: [localFolderA, localFolderB],
    })
    assert.equal(directFoldersInspect.readyCount, 2)
    assert.equal(directFoldersInspect.items.length, 2)

    const localSingle = await svc.handle(0, 15, {
      action: 'skills.installLocal',
      folders: [localFolderA],
      agents: 'all',
      confirm: true,
    })
    assert.equal(localSingle.status, 'installed')
    assert.equal(localSingle.installedCount, 1)

    // Verify live-kept-skills.ts disk serialization and restore roundtrip!
    const forDisk = managedSkillsForDisk(settings.snapshot())
    assert.ok(forDisk, 'managedSkillsForDisk accepts persisted local + remote skills')
    const restoredFile = restoreManagedSkills(
      structuredClone(DEFAULT_SETTINGS),
      JSON.parse(JSON.stringify(forDisk)),
    )
    const persistedLocal = restoredFile.marketplace.skills.find((s) => s.name === 'source-a')
    assert.ok(persistedLocal, 'local skill round-tripped cleanly via live-kept-skills')
    assert.equal(persistedLocal.source, 'local')
    assert.equal(persistedLocal.version, null)
    assert.equal(
      persistedLocal.origin,
      localFolderA,
      'local skill preserves real user source folder path for localSkillSources/syncLocalSkills',
    )

    // 7. External skill import with conflict detection & rename resolution.
    localConflictExisting = {
      id: persistedLocal.id,
      name: 'my-ext-skill',
      origin: persistedLocal.origin,
      description: 'Existing skill',
      skillMd: '# existing',
    }
    const extConflict = await svc.handle(0, 16, {
      action: 'skills.importExternal',
      handle: initial.external[0].handle,
      conflict: 'check',
    })
    assert.equal(extConflict.status, 'conflict')
    assert.equal(extConflict.conflict.existing.skillMd, '# existing')

    const extRenamed = await svc.handle(0, 17, {
      action: 'skills.importExternal',
      handle: initial.external[0].handle,
      conflict: 'rename',
      newName: 'my-ext-skill-2',
    })
    assert.equal(extRenamed.status, 'imported')
    assert.equal(extRenamed.skill.name, 'my-ext-skill-2')
    assert.equal(
      settings.snapshot().marketplace.skills.find((s) => s.id === extRenamed.skill.id)?.origin,
      extFolder,
      'external import preserves real source folder path',
    )
    localConflictExisting = null

    // 8. Configure agents, toggle single + batch unused off, builtin skill guard.
    await svc.handle(0, 18, {
      action: 'skills.setAgents',
      skillId: 'anthropics/skills:pdf',
      agents: ['claude-code'],
    })
    assert.deepEqual(
      settings.snapshot().marketplace.skills.find((s) => s.id === 'anthropics/skills:pdf')?.agents,
      ['claude-code'],
    )

    const stateWithUnused = await svc.handle(0, 19, { action: 'skills.state' })
    assert.equal(stateWithUnused.unusedCount, 1)

    const batchOff = await svc.handle(0, 20, {
      action: 'skills.setEnabledBatch',
      skillIds: ['anthropics/skills:pdf'],
      enabled: false,
    })
    assert.equal(batchOff.changedCount, 1)
    assert.equal(
      settings.snapshot().marketplace.skills.find((s) => s.id === 'anthropics/skills:pdf')?.on,
      false,
    )

    await svc.handle(0, 21, {
      action: 'skills.setBuiltinEnabled',
      name: 'kettu-artifacts',
      enabled: false,
    })
    assert.deepEqual(settings.snapshot().marketplace.disabledBuiltinSkills, ['kettu-artifacts'])

    // Built-in skill disabled by MCP group cannot be toggled directly.
    await assert.rejects(
      () =>
        svc.handle(0, 22, {
          action: 'skills.setBuiltinEnabled',
          name: 'kettu-browser',
          enabled: true,
        }),
      { code: 'operation_restricted' },
    )

    // 9. Terminal CLI symlink sync + host event forwarding.
    const termRes = await svc.handle(0, 23, {
      action: 'skills.setTerminalSync',
      agentId: 'claude-code',
      on: true,
    })
    assert.equal(termRes.rows[0].on, true)
    assert.equal(termRes.rows[0].syncedCount, 2)

    svc.receive({ type: 'market.skillTerminalChanged' })
    assert.equal(emitted.length, 1)
    assert.deepEqual(emitted[0], [0, { event: 'skillsTerminalChanged' }])

    // 10. Check updates, update (preserving on/agents), reload, local sync confirm, and 7-day rollback.
    const updates = await svc.handle(0, 24, { action: 'skills.checkUpdates' })
    assert.equal(updates.updates['anthropics/skills:pdf'].hasUpdate, true)

    catalogVersion = nextCommit
    const updated = await svc.handle(0, 25, {
      action: 'skills.update',
      skillId: 'anthropics/skills:pdf',
    })
    assert.equal(updated.skill.rawVersion, nextCommit)
    assert.equal(updated.skill.on, false, 'update preserves disabled state')
    assert.deepEqual(updated.skill.agents, ['claude-code'], 'update preserves per-agent selection')
    assert.ok(updated.skill.recentUpdate, 'recentUpdate available for rollback')

    const rolledBack = await svc.handle(0, 26, {
      action: 'skills.rollBack',
      skillId: 'anthropics/skills:pdf',
    })
    assert.equal(rolledBack.skill.rawVersion, officialCommit)

    const reloadedSkill = await svc.handle(0, 27, {
      action: 'skills.reload',
      skillId: persistedLocal.id,
    })
    assert.equal(reloadedSkill.skill.description, 'Reloaded description')

    // Local skill sources + syncLocalSkills with new-tools confirmation digest.
    const sourcesRes = await svc.handle(0, 270, {
      action: 'skills.localSources',
      skillIds: [persistedLocal.id],
    })
    assert.equal(sourcesRes.sources[persistedLocal.id].state, 'changed')

    const syncAsk = await svc.handle(0, 271, {
      action: 'skills.syncLocal',
      items: [{ id: persistedLocal.id }],
    })
    assert.equal(syncAsk.asks.length, 1)
    assert.deepEqual(syncAsk.asks[0].tools, ['Bash(npm:*)'])
    assert.equal(syncAsk.asks[0].digest, syncDigest)

    const syncConfirmed = await svc.handle(0, 272, {
      action: 'skills.syncLocal',
      items: [{ id: persistedLocal.id, confirmed: syncDigest }],
    })
    assert.deepEqual(syncConfirmed.syncedIds, [persistedLocal.id])

    // 11. Uninstall requires confirm:true, refuses plugin skills, and supports Undo via restoreSkill.
    await assert.rejects(
      () =>
        svc.handle(0, 28, {
          action: 'skills.uninstall',
          skillId: 'anthropics/skills:pdf',
          confirm: false,
        }),
      { code: 'operation_restricted' },
    )
    const removed = await svc.handle(0, 29, {
      action: 'skills.uninstall',
      skillId: 'anthropics/skills:pdf',
      confirm: true,
    })
    assert.match(removed.undoToken, /^skillundo_[0-9a-f]{32}$/)
    assert.equal(
      settings.snapshot().marketplace.skills.some((s) => s.id === 'anthropics/skills:pdf'),
      false,
    )

    const undone = await svc.handle(0, 30, {
      action: 'skills.undoUninstall',
      undoToken: removed.undoToken,
    })
    assert.equal(restoreCalls, 1, 'undoUninstall calls market.restoreSkill first')
    assert.equal(undone.skill.id, 'anthropics/skills:pdf')
    assert.equal(
      settings.snapshot().marketplace.skills.some((s) => s.id === 'anthropics/skills:pdf'),
      true,
    )

    // Plugin-owned skills cannot be removed independently, reflect parent plugin state,
    // and cannot be toggled while the parent plugin is disabled.
    await settings.applyPluginMarketplaceEdit({
      skillsEdit: {
        put: [
          {
            id: 'plugin:p0123456789ab:bundled',
            name: 'bundled',
            description: 'From plugin',
            source: 'plugin',
            origin: 'sample',
            version: '1.0.0',
            agents: 'all',
            on: true,
          },
        ],
      },
    })
    const pluginOffState = await svc.handle(0, 310, { action: 'skills.state' })
    const pluginSkill = pluginOffState.installed.find(
      (s) => s.id === 'plugin:p0123456789ab:bundled',
    )
    assert.equal(pluginSkill.pluginId, 'p0123456789ab')
    assert.equal(pluginSkill.pluginName, 'Sample Pack')
    assert.equal(pluginSkill.pluginOff, true)
    assert.equal(pluginSkill.canRemove, false)

    await assert.rejects(
      () =>
        svc.handle(0, 311, {
          action: 'skills.setEnabled',
          skillId: 'plugin:p0123456789ab:bundled',
          enabled: false,
        }),
      { code: 'operation_restricted' },
    )
    const batchSkipPluginOff = await svc.handle(0, 312, {
      action: 'skills.setEnabledBatch',
      skillIds: ['plugin:p0123456789ab:bundled'],
      enabled: false,
    })
    assert.equal(batchSkipPluginOff.changedCount, 0)

    // Enabling the parent plugin emits skillsPluginsChanged and unlocks toggling.
    samplePluginEnabled = true
    svc.receive({ type: 'plugins.changed' })
    assert.ok(emitted.some(([, data]) => data?.event === 'skillsPluginsChanged'))
    const pluginOnState = await svc.handle(0, 313, { action: 'skills.state' })
    const unlockedSkill = pluginOnState.installed.find(
      (s) => s.id === 'plugin:p0123456789ab:bundled',
    )
    assert.equal(unlockedSkill.pluginOff, false)
    const toggledPluginSkill = await svc.handle(0, 314, {
      action: 'skills.setEnabled',
      skillId: 'plugin:p0123456789ab:bundled',
      enabled: false,
    })
    assert.equal(toggledPluginSkill.enabled, false)

    await assert.rejects(
      () =>
        svc.handle(0, 31, {
          action: 'skills.uninstall',
          skillId: 'plugin:p0123456789ab:bundled',
          confirm: true,
        }),
      { code: 'operation_restricted' },
    )

    // 11b. High-fidelity Markdown/files/allowlist: preserves multilingual text, emoji,
    // safe documentation links (while scrubbing URL credentials/tokens), >12000B SKILL.md
    // up to 256 KiB via skills.detailChunk, >120 files, 200-char allowed-tools, and
    // frontmatter tool/license extraction for non-catalog installed skills.
    const longRule = `Bash(npx --yes @acme/cli --config=${'a'.repeat(140)} *)`
    assert.ok(longRule.length > 120 && longRule.length <= 200)
    const richIntro =
      '# 🦊 多语言技能指南 🚀\n\n' +
      '支持中文、日本語、한국어、👨‍👩‍👧‍👦 表情与非 BMP 字符 𠀀。\n' +
      '\tIndented code line preserves tab.\n' +
      'Docs: https://docs.anthropic.com/guide?lang=zh-CN&v=2#install\n' +
      'Creds: https://alice:s3cr3t@docs.example.com/api?lang=en&access_token=tok_secret_99&api_key=sk-1234567890abcdef1234#token=fragsecret&sec=1\n' +
      'Auth header: Bearer super_secret_bearer_token_12345 and ghp_abcdefghijklmnopqrstuvwxyz012345\n\n'
    const fillerLine = 'Line with 中文 🚀 and https://example.com/docs/page?lang=zh-CN#part\n'
    const repeatCount = Math.ceil((150 * 1024) / Buffer.byteLength(fillerLine, 'utf8'))
    const largeBody = richIntro + fillerLine.repeat(repeatCount) + '## Tail Marker 🏁\n'
    const largeFiles = Array.from({ length: 320 }, (_, i) => ({
      path: `references/section-${String(i).padStart(3, '0')}/guide-中文-${i}.md`,
      size: 512 + i,
    }))
    customSkillFilesOverride = {
      id: persistedLocal.id,
      payload: {
        name: persistedLocal.name,
        description: '本地详细描述 '.repeat(80),
        skillMd: `---\nname: ${persistedLocal.name}\nlicense: Apache-2.0 WITH LLVM-exception\nallowed-tools:\n  - "${longRule}"\n---\n\n${largeBody}`,
        files: largeFiles,
      },
    }

    const richDetail = await svc.handle(0, 315, {
      action: 'skills.detail',
      kind: 'installed',
      id: persistedLocal.id,
    })
    assert.equal(
      richDetail.truncated,
      false,
      '150 KiB SKILL.md and 320 files are within 256 KiB / 500 host limits',
    )
    assert.ok(richDetail.markdownTotalBytes > 140 * 1024)
    assert.equal(richDetail.hasMoreMarkdown, true)
    assert.equal(richDetail.filesTotalCount, 320)
    assert.equal(richDetail.files.length, 200)
    assert.equal(richDetail.hasMoreFiles, true)
    assert.deepEqual(
      richDetail.allowedTools,
      [longRule],
      'extracts 200-char allowed-tools from frontmatter',
    )
    assert.equal(richDetail.license, 'Apache-2.0 WITH LLVM-exception')
    assert.ok(richDetail.markdown.includes('🦊 多语言技能指南 🚀'))
    assert.ok(richDetail.markdown.includes('👨‍👩‍👧‍👦'))
    assert.ok(richDetail.markdown.includes('𠀀'))
    assert.ok(richDetail.markdown.includes('\tIndented code line preserves tab.'))
    assert.ok(
      richDetail.markdown.includes('https://docs.anthropic.com/guide?lang=zh-CN&v=2#install'),
    )
    assert.ok(richDetail.markdown.includes('https://docs.example.com/api?lang=en#sec=1'))
    assert.ok(!richDetail.markdown.includes('s3cr3t'))
    assert.ok(!richDetail.markdown.includes('tok_secret_99'))
    assert.ok(!richDetail.markdown.includes('fragsecret'))
    assert.ok(!richDetail.markdown.includes('super_secret_bearer_token_12345'))
    assert.ok(!richDetail.markdown.includes('ghp_abcdefghijklmnopqrstuvwxyz012345'))

    // Stream remaining SKILL.md chunks until EOF.
    let assembledMd = richDetail.markdown
    let mdOffset = richDetail.markdownLoadedBytes
    let hasMoreMd = richDetail.hasMoreMarkdown
    let chunkRounds = 0
    while (hasMoreMd) {
      chunkRounds++
      assert.ok(chunkRounds < 10, 'chunked transfer terminates promptly')
      const next = await svc.handle(0, 3150 + chunkRounds, {
        action: 'skills.detailChunk',
        kind: 'installed',
        id: persistedLocal.id,
        markdownOffset: mdOffset,
      })
      assembledMd += next.markdownChunk
      mdOffset = next.markdownLoadedBytes
      hasMoreMd = next.hasMoreMarkdown
    }
    assert.equal(mdOffset, richDetail.markdownTotalBytes)
    assert.ok(
      assembledMd.includes('## Tail Marker 🏁'),
      'full 150 KiB SKILL.md reconstructed intact',
    )

    // Stream remaining files chunk (>120 / >200 files).
    const filesChunk = await svc.handle(0, 3160, {
      action: 'skills.detailChunk',
      kind: 'installed',
      id: persistedLocal.id,
      filesOffset: 200,
    })
    assert.equal(filesChunk.files.length, 120)
    assert.equal(filesChunk.hasMoreFiles, false)
    assert.equal(filesChunk.filesTotalCount, 320)
    assert.equal(filesChunk.files[119].path, 'references/section-319/guide-中文-319.md')

    // Over-limit SKILL.md (>256 KiB) caps cleanly at 256 KiB on UTF-8 boundary with truncated=true.
    const over256 = '🚀中文内容'.repeat(30_000)
    customSkillFilesOverride = {
      id: persistedLocal.id,
      payload: {
        name: persistedLocal.name,
        description: 'Oversized test',
        skillMd: over256,
        files: [{ path: 'SKILL.md', size: Buffer.byteLength(over256, 'utf8') }],
      },
    }
    const cappedDetail = await svc.handle(0, 3161, {
      action: 'skills.detail',
      kind: 'installed',
      id: persistedLocal.id,
    })
    assert.equal(cappedDetail.truncated, true)
    assert.ok(cappedDetail.markdownTotalBytes <= 256 * 1024)
    assert.ok(cappedDetail.markdownTotalBytes > 255 * 1024)
    customSkillFilesOverride = null

    // skills.detailChunk rejects missing offset or unexpected fields.
    await assert.rejects(
      () =>
        svc.handle(0, 3162, {
          action: 'skills.detailChunk',
          kind: 'installed',
          id: persistedLocal.id,
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 3163, {
          action: 'skills.detailChunk',
          kind: 'installed',
          id: persistedLocal.id,
          markdownOffset: 0,
          extra: 1,
        }),
      { code: 'unexpected_field' },
    )

    // Community kettu skill update respects marketplaceCatalog independent of cloud.enabled.
    await settings.mutate((cur) => ({
      ...cur,
      cloud: { ...cur.cloud, enabled: false, marketplaceCatalog: true },
    }))
    const kettuUpdated = await svc.handle(0, 3164, {
      action: 'skills.update',
      skillId: `kettu:${officialListingId}`,
    })
    assert.equal(kettuUpdated.skill.id, `kettu:${officialListingId}`)

    await settings.mutate((cur) => ({
      ...cur,
      cloud: { ...cur.cloud, enabled: false, marketplaceCatalog: false },
    }))
    await assert.rejects(
      () =>
        svc.handle(0, 3165, {
          action: 'skills.update',
          skillId: `kettu:${officialListingId}`,
        }),
      { code: 'operation_restricted' },
    )
    await settings.mutate((cur) => ({
      ...cur,
      cloud: { ...cur.cloud, enabled: true, marketplaceCatalog: true },
    }))

    // 11c. GitHub URL variants (github.com/owner/repo and /releases/tag/...) and paired remoteAdmin.
    const ghNoScheme = await svc.handle(0, 3170, {
      action: 'skills.inspectGithub',
      url: 'github.com/acme/skills',
    })
    assert.equal(ghNoScheme.action, 'skills.inspectGithub')
    const ghReleaseTag = await svc.handle(0, 3171, {
      action: 'skills.inspectGithub',
      url: 'https://github.com/acme/skills/releases/tag/v1.0.0',
    })
    assert.equal(ghReleaseTag.action, 'skills.inspectGithub')

    let remoteSkillsList = []
    const remoteSkillsSvc = new MarketSkills(ctx, undefined, {
      async getSettings() {
        return { marketplace: { skills: remoteSkillsList } }
      },
      async updateSettings(patch) {
        if (patch.marketplace?.skillsEdit?.put) {
          for (const item of patch.marketplace.skillsEdit.put) {
            remoteSkillsList = [...remoteSkillsList.filter((s) => s.id !== item.id), item]
          }
        }
        return { marketplace: { skills: remoteSkillsList } }
      },
    })
    const remoteState = await remoteSkillsSvc.handle(0, 3172, { action: 'skills.state' })
    assert.equal(remoteState.canEdit, true)
    const remoteGhInstalled = await remoteSkillsSvc.handle(0, 3173, {
      action: 'skills.installGithub',
      url: 'github.com/acme/skills',
      agents: 'all',
      confirm: true,
    })
    assert.equal(remoteGhInstalled.status, 'installed')
    assert.equal(remoteSkillsList.length, 1)
    await remoteSkillsSvc.close()

    // 12. Read-only / missing LiveSettings mode allows read actions and rejects mutations.
    const readOnly = new MarketSkills(ctx)
    const roState = await readOnly.handle(0, 32, { action: 'skills.state' })
    assert.equal(roState.canEdit, false)
    await assert.rejects(
      () =>
        readOnly.handle(0, 33, {
          action: 'skills.setEnabled',
          skillId: 'anthropics/skills:pdf',
          enabled: true,
        }),
      { code: 'operation_restricted' },
    )

    // 13. Close rejects subsequent requests cleanly.
    await svc.close()
    await assert.rejects(() => svc.handle(0, 34, { action: 'skills.state' }), {
      code: 'request_failed',
    })
    assert.ok(rpcCalls.length > 10)
    assert.ok(applied.length > 0)
    assert.ok(PreviewError)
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
    const [skillsMod, keptMod, sharedSettingsMod, protoMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-skills.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-kept-skills.ts')),
      server.ssrLoadModule(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'protocol.ts')),
    ])
    await verifyLiveMarketSkills({
      MarketSkills: skillsMod.MarketSkills,
      managedSkillsForDisk: keptMod.managedSkillsForDisk,
      restoreManagedSkills: keptMod.restoreManagedSkills,
      DEFAULT_SETTINGS: sharedSettingsMod.DEFAULT_SETTINGS,
      PreviewError: protoMod.PreviewError,
    })
    console.log('Live market skills checks passed.')
  } finally {
    await server.close()
  }
}
