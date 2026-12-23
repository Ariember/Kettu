// End-to-end verification for `MigrationService` (`native/desktop/preview/live-migration.ts`):
// - Strict `migration.*` action/field validation and opaque `previewId` isolation
// - External tool migration (`migration.detect`, `cacheStatus`, `clearCache`, `scan`,
//   `cancelScan`, `inspectOffline`, `apply`, and live `migration.progress` push forwarding)
// - Unified Import Bot collision-safe identity & explicit zero-default project grants
// - Session Import 2.0 (`sessions.discoverImportable`, `previewImportable`, `import`,
//   `importBatch` with `overrideCwd`, and `registerImportConfigDir`)
// - Graceful `close()` cancelling in-flight scans and rejecting subsequent calls
// Run with `node native/desktop/preview/live-migration.test.mjs`.

import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

function makeSamplePlan(overrides = {}) {
  return {
    schemaVersion: 1,
    migratorVersion: '0.1.0',
    generatedAt: '2026-12-23T00:00:00.000Z',
    sources: [
      {
        source: 'orca',
        label: 'Orca',
        detected: true,
        inspectedPaths: ['/Users/dev/.orca'],
        foundPaths: ['/Users/dev/.orca'],
      },
    ],
    projects: [
      {
        id: 'proj-1',
        source: 'orca',
        name: 'Kettu',
        path: '/Users/dev/code/Kettu',
        worktreePaths: ['/Users/dev/code/Kettu-wt'],
        defaultBranch: 'main',
      },
    ],
    sessions: [
      {
        dedupeKey: 'claude-code\0\0sess-1',
        source: 'orca',
        harnessId: 'claude-code',
        canonicalConfigDir: null,
        nativeSessionId: 'sess-1',
        title: 'Refactor migration service',
        cwd: '/Users/dev/code/Kettu',
        projectRoot: '/Users/dev/code/Kettu',
        externalWorktree: false,
        tier: 'A',
      },
    ],
    bots: [
      {
        id: 'bot-orca-1',
        source: 'orca',
        origin: 'orca',
        name: 'Release Bot',
        handle: 'release-bot',
        description: 'Checks changelogs',
        roleMarkdown: '# Release Bot\nReview notes.',
        roleSource: 'SOUL.md',
        memories: [{ filename: 'notes.md', content: '# Notes\nKeep tidy.' }],
        skillRefs: ['release-notes'],
        routines: [{ name: 'Daily check', schedule: '0 9 * * *', enabled: false }],
        sourcePath: '/Users/dev/.orca/bots/release-bot',
      },
    ],
    repoInitScripts: [
      {
        source: 'orca',
        projectPath: '/Users/dev/code/Kettu',
        filename: 'setup.sh',
        filePath: '/Users/dev/code/Kettu/setup.sh',
        preview: 'pnpm install',
        defaultSelected: false,
      },
    ],
    skipped: [
      {
        source: 'orca',
        category: 'credential',
        label: 'auth.json',
        reason: 'Contains sign-in token',
        path: '/Users/dev/.orca/bots/release-bot/auth.json',
      },
      {
        source: 'orca',
        category: 'secret-memory',
        label: 'api-keys.md',
        reason: 'Suspected secret',
        path: '/Users/dev/.orca/bots/release-bot/api-keys.md',
      },
    ],
    warnings: [],
    ...overrides,
  }
}

function makeSamplePreview(plan, overrides = {}) {
  return {
    plan,
    migrator: {
      version: '0.1.0',
      sizeBytes: 31_488,
      sha256: 'a'.repeat(64),
      verified: true,
    },
    sourceKind: 'orca',
    sourceLabel: 'Orca',
    summary: {
      projectsTotal: plan.projects.length,
      projectsNew: plan.projects.length,
      projectsAlreadyAdded: 0,
      projectsRepeated: 0,
      projectNames: plan.projects.map((p) => p.name),
      externalWorktreesCount: 1,
      sessionsTotal: plan.sessions.length,
      sessionsNew: plan.sessions.length,
      sessionsAlreadyImported: 0,
      sessionsNativeCount: plan.sessions.length,
      sessionsReplicaCount: 0,
      botsTotal: plan.bots.length,
      botNames: plan.bots.map((b) => b.name),
      botMemoriesCount: 1,
      botSkillRefsCount: 1,
      botPausedRoutinesCount: 1,
      repoInitScriptsCount: plan.repoInitScripts.length,
      repoInitScriptFilenames: plan.repoInitScripts.map((s) => s.filename),
      repoInitScriptPreviews: plan.repoInitScripts.map((s) => s.preview),
      skippedCount: plan.skipped.length,
      skippedItems: plan.skipped,
    },
    ...overrides,
  }
}

export async function verifyMigrationService({ MigrationService, isMigrationAction }) {
  // 1. Action routing predicate
  assert.equal(isMigrationAction({ action: 'migration.detect' }), true)
  assert.equal(isMigrationAction({ action: 'migration.discoverSessions' }), true)
  assert.equal(isMigrationAction({ action: 'snapshot' }), false)
  assert.equal(isMigrationAction({ action: 'nativeext.overview' }), false)
  assert.equal(isMigrationAction(null), false)
  assert.equal(isMigrationAction('migration.detect'), false)

  const calls = []
  const emitted = []
  let cacheState = {
    cached: true,
    version: '0.1.0',
    sizeBytes: 31_488,
    sha256: 'b'.repeat(64),
    verified: true,
    updatedAt: '2026-12-23T00:00:00.000Z',
  }
  const activeProjects = [
    { path: '/Users/dev/code/Kettu', name: 'Kettu', missing: false },
    { path: '/Users/dev/code/Docs', name: 'Docs', missing: false },
  ]
  const existingBots = [{ id: 'bot-existing', name: 'Release Bot', handle: 'release-bot' }]

  let releaseSlowScan = null
  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'migration.detect':
          return {
            sources: [
              {
                source: 'orca',
                label: 'Orca',
                detected: true,
                inspectedPaths: ['/Users/dev/.orca'],
                foundPaths: ['/Users/dev/.orca'],
                summaryHint: '1 project',
              },
              {
                source: 't3',
                label: 'T3 Code',
                detected: false,
                inspectedPaths: ['/Users/dev/.t3'],
                foundPaths: [],
              },
              {
                source: 'paseo',
                label: 'Paseo',
                detected: false,
                inspectedPaths: ['/Users/dev/.paseo'],
                foundPaths: [],
              },
            ],
            cache: cacheState,
          }
        case 'migration.cacheStatus':
          return cacheState
        case 'migration.clearCache':
          cacheState = {
            cached: false,
            version: null,
            sizeBytes: 0,
            sha256: null,
            verified: false,
            updatedAt: null,
          }
          return { cleared: true }
        case 'migration.scan':
          if (params.scanId === 'slow-scan') {
            await new Promise((resolve) => {
              releaseSlowScan = resolve
            })
            throw new Error('cancelled')
          }
          return makeSamplePreview(makeSamplePlan())
        case 'migration.cancelScan':
          return { cancelled: true }
        case 'migration.inspectOffline': {
          const botOnlyPlan = makeSamplePlan({
            migratorVersion: 'offline-zip',
            projects: [],
            sessions: [],
            repoInitScripts: [],
            bots: [
              {
                id: 'zip-bot-1',
                source: 'orca',
                origin: 'kettu-zip',
                name: 'Release Bot',
                handle: 'release-bot',
                roleMarkdown: '# Zip Bot',
                roleSource: 'ROLE.md',
                memories: [],
                skillRefs: [],
                routines: [],
                sourcePath: '/tmp/release-bot.zip',
                workspaceFileCount: 3,
                workspaceMarkdownCount: 2,
                archiveSizeBytes: 8_192,
                zipChecked: true,
                zipTraversalRejectedCount: 1,
              },
            ],
          })
          return makeSamplePreview(botOnlyPlan, {
            migrator: null,
            sourceKind: 'offline',
            sourceLabel: 'Offline package',
            offlineHandle: 'secret-host-offline-handle-1',
          })
        }
        case 'migration.apply':
          if (params.options.clearCacheAfter !== false) {
            cacheState = {
              cached: false,
              version: null,
              sizeBytes: 0,
              sha256: null,
              verified: false,
              updatedAt: null,
            }
          }
          return {
            projectsAdded: params.options.importProjects ? 1 : 0,
            projectsSkipped: 0,
            projectsRepeated: 0,
            projectsFailed: 0,
            sessionsImported: params.options.importSessions ? 1 : 0,
            sessionsNativeImported: params.options.importSessions ? 1 : 0,
            sessionsReplicaImported: 0,
            sessionsSkipped: 0,
            sessionsFailed: 0,
            botsCreated: params.options.importBots ? 1 : 0,
            botMemoriesImported: params.options.importBots ? 1 : 0,
            botRoutinesCreatedPaused: params.options.importBots ? 1 : 0,
            repoInitScriptsSaved: params.options.importRepoInitScripts ? 1 : 0,
            skippedItems: params.plan.skipped,
            warnings: [],
            cacheCleared: params.options.clearCacheAfter !== false,
            errors: [],
            createdBotIds: params.options.importBots ? ['created-bot-1'] : [],
          }
        case 'bots.list':
          return { bots: existingBots, requests: [], channels: [] }
        case 'projects.list':
          return activeProjects
        case 'agents.list':
          return [
            {
              id: 'claude-code',
              harnessId: 'claude-code',
              name: 'Claude Code',
              disabled: false,
              state: 'ready',
            },
            { id: 'codex', harnessId: 'codex', name: 'Codex', disabled: false, state: 'ready' },
            { id: 'gemini', harnessId: 'gemini', name: 'Gemini', disabled: true, state: 'ready' },
          ]
        case 'sessions.discoverImportable':
          return {
            sessions: [
              {
                dedupeKey: 'claude-code\0/Users/dev/.claude-work\0s-1',
                harnessId: 'claude-code',
                agentId: null,
                acpSessionId: 's-1',
                remoteSessionId: null,
                title: 'Build GPUI migration UI',
                firstPrompt: 'Implement migration wizard',
                createdAt: '2026-12-22T10:00:00.000Z',
                updatedAt: '2026-12-23T10:00:00.000Z',
                model: 'claude-sonnet-4-5',
                messageCount: 12,
                cwd: '/Users/dev/code/Kettu',
                cwdExists: true,
                attributedProjectPath: '/Users/dev/code/Kettu',
                worktreePath: null,
                worktreeBranch: 'main',
                externalWorktree: false,
                configDir: '/Users/dev/.claude-work',
                canonicalConfigDir: '/Users/dev/.claude-work',
                unregisteredConfigDir: true,
                canRegisterConfigDir: true,
                suggestedAgentName: 'Claude Code (work)',
                tier: 'native',
                historyInOriginalTool: false,
                channel: 'disk',
                cache: null,
                held: false,
                imported: false,
                importedSessionId: null,
                importedProjectPath: null,
              },
              {
                dedupeKey: 'codex\0\0s-missing',
                harnessId: 'codex',
                agentId: 'codex',
                acpSessionId: 's-missing',
                remoteSessionId: null,
                title: 'Old worktree session',
                firstPrompt: 'Fix build',
                createdAt: '2026-12-21T10:00:00.000Z',
                updatedAt: '2026-12-21T11:00:00.000Z',
                model: 'gpt-5',
                messageCount: 4,
                cwd: '/Users/dev/code/deleted-dir',
                cwdExists: false,
                attributedProjectPath: '/Users/dev/code/deleted-dir',
                worktreePath: null,
                worktreeBranch: null,
                externalWorktree: false,
                configDir: null,
                canonicalConfigDir: '',
                unregisteredConfigDir: false,
                canRegisterConfigDir: false,
                tier: 'native',
                historyInOriginalTool: false,
                channel: 'disk',
                cache: null,
                held: true,
                imported: false,
                importedSessionId: null,
                importedProjectPath: null,
              },
            ],
            projects: [
              {
                path: '/Users/dev/code/Kettu',
                registered: true,
                exists: true,
                sessionCount: 1,
                importableCount: 1,
                latestUpdatedAt: 1_760_000_000_000,
                worktrees: [],
                harnesses: ['claude-code'],
              },
            ],
            unregisteredConfigDirs: [
              {
                harnessId: 'claude-code',
                configDir: '/Users/dev/.claude-work',
                canonicalConfigDir: '/Users/dev/.claude-work',
                suggestedName: 'Claude Code (work)',
                canRegister: true,
                sessionCount: 1,
              },
            ],
            warnings: [],
            total: 2,
            nextCursor: null,
          }
        case 'sessions.previewImportable':
          return {
            dedupeKey: 'claude-code\0/Users/dev/.claude-work\0s-1',
            harnessId: params.harnessId,
            agentId: params.agentId ?? null,
            nativeSessionId: params.nativeSessionId,
            title: 'Build GPUI migration UI',
            firstPrompt: 'Implement migration wizard',
            latestReply: 'Done!',
            recentTurns: [
              { role: 'user', text: 'Implement migration wizard', at: '2026-12-23T10:00:00.000Z' },
              { role: 'assistant', text: 'Done!', at: '2026-12-23T10:01:00.000Z' },
            ],
            turnCount: 2,
            messageCount: 12,
            createdAt: '2026-12-22T10:00:00.000Z',
            updatedAt: '2026-12-23T10:00:00.000Z',
            model: 'claude-sonnet-4-5',
            cwd: '/Users/dev/code/Kettu',
            cwdExists: true,
            attributedProjectPath: '/Users/dev/code/Kettu',
            worktreePath: null,
            worktreeBranch: 'main',
            externalWorktree: false,
            configDir: '/Users/dev/.claude-work',
            unregisteredConfigDir: true,
            canRegisterConfigDir: true,
            suggestedAgentName: 'Claude Code (work)',
            tier: 'native',
            historyInOriginalTool: false,
            remoteSessionId: null,
            cache: null,
            held: false,
            imported: false,
            importedSessionId: null,
            importedProjectPath: null,
          }
        case 'sessions.import':
          if (params.acpSessionId === 's-missing-raw' && !params.overrideCwd) {
            throw { data: { importCode: 'cwd_missing', missingCwd: '/Users/dev/code/raw-missing' } }
          }
          if (params.acpSessionId === 's-missing' && !params.overrideCwd && !params.fork) {
            const err = new Error('Working directory is missing')
            err.data = { importCode: 'cwd_missing', missingCwd: '/Users/dev/code/deleted-dir' }
            throw err
          }
          return {
            id: `imported-${params.acpSessionId}`,
            title: params.fork ? 'Forked copy' : 'Imported session',
            projectPath: params.overrideCwd ?? params.projectPath ?? '',
            agentId: params.continueWithAgentId ?? params.agentId,
            scratch: params.projectPath === null,
          }
        case 'sessions.importBatch':
          return {
            importedCount: 1,
            failedCount: 1,
            addedProjects: ['/Users/dev/code/Kettu'],
            results: [
              {
                index: 0,
                clientKey: params.items[0].clientKey,
                acpSessionId: params.items[0].acpSessionId,
                ok: true,
                tier: 'native',
                session: {
                  id: 'batch-s-1',
                  title: 'Build GPUI migration UI',
                  projectPath: '/Users/dev/code/Kettu',
                  agentId: 'claude-code',
                  scratch: false,
                },
              },
              {
                index: 1,
                clientKey: params.items[1]?.clientKey ?? 'k2',
                acpSessionId: params.items[1]?.acpSessionId ?? 's-missing',
                ok: false,
                error: {
                  code: 'cwd_missing',
                  message: 'Directory missing',
                  needsOverrideCwd: true,
                  missingCwd: '/Users/dev/code/deleted-dir',
                },
              },
            ],
          }
        case 'sessions.registerImportConfigDir':
          return {
            agentId: 'claude-code:work',
            name: params.name ?? 'Claude Code (work)',
            configDir: params.configDir,
            alreadyRegistered: false,
          }
        default:
          throw new Error(`Unexpected RPC: ${method}`)
      }
    },
  }

  const ctx = {
    port,
    profile: '/tmp/kettu-migration-test',
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      emitted.push([id, data])
    },
  }
  const settings = {
    locale: () => 'en',
  }

  const service = new MigrationService(ctx, settings)

  // 2. Validation rejections
  await assert.rejects(() => service.handle(0, 1, { action: 'migration.unknown' }), {
    code: 'unsupported_op',
  })
  await assert.rejects(() => service.handle(0, 2, { action: 'migration.detect', extra: 1 }), {
    code: 'unexpected_field',
  })
  await assert.rejects(() => service.handle(0, 3, { action: 'migration.scan', source: 'vscode' }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    () =>
      service.handle(0, 4, {
        action: 'migration.inspectOffline',
        targetPath: 'relative/path.zip',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'migration.apply',
        previewId: 'nonexistent',
        importProjects: true,
        importSessions: true,
        importBots: true,
        importRepoInitScripts: false,
      }),
    { code: 'not_found' },
  )

  // 3. Detect + cacheStatus + clearCache
  const detected = await service.handle(0, 10, { action: 'migration.detect' })
  assert.equal(detected.action, 'migration.detect')
  assert.equal(detected.sources.length, 3)
  assert.equal(detected.sources[0].source, 'orca')
  assert.equal(detected.sources[0].detected, true)
  assert.equal(detected.sources[0].foundCount, 1)
  assert.ok(!('foundPaths' in detected.sources[0]), 'must not leak raw foundPaths array')
  assert.equal(detected.cache.cached, true)

  const cacheBefore = await service.handle(0, 11, { action: 'migration.cacheStatus' })
  assert.equal(cacheBefore.cache.verified, true)

  const cleared = await service.handle(0, 12, { action: 'migration.clearCache' })
  assert.equal(cleared.cleared, true)
  assert.equal(cleared.cache.cached, false)

  // 4. Live progress forwarding
  service.receive({
    type: 'migration.progress',
    progress: {
      scanId: 'scan-1',
      stage: 'verifying',
      source: 'orca',
      percent: 62,
      version: '0.1.0',
      sizeBytes: 31_488,
      sha256Prefix: 'abcdef012345',
    },
  })
  service.receive({ type: 'other.event' })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0][0], 0)
  assert.equal(emitted[0][1].event, 'migration.progress')
  assert.equal(emitted[0][1].progress.stage, 'verifying')

  // 5. Scan -> opaque previewId -> apply (single-use)
  const scanRes = await service.handle(0, 13, {
    action: 'migration.scan',
    scanId: 'scan-1',
    source: 'orca',
  })
  assert.equal(scanRes.action, 'migration.scan')
  assert.equal(scanRes.isBotOnly, false)
  assert.ok(typeof scanRes.previewId === 'string' && scanRes.previewId.length > 0)
  assert.ok(!('plan' in scanRes), 'raw MigrationPlanV1 must stay host-side')
  assert.ok(!('offlineHandle' in scanRes), 'offlineHandle must never cross to renderer')
  assert.equal(scanRes.bots[0].proposedName, 'Release Bot 2')
  assert.equal(scanRes.bots[0].collided, true)
  assert.deepEqual(scanRes.bots[0].secretMemoryLabels, ['api-keys.md'])
  assert.equal(scanRes.bots[0].skippedCredentialCount, 1)

  const applyRes = await service.handle(0, 14, {
    action: 'migration.apply',
    previewId: scanRes.previewId,
    importProjects: true,
    importSessions: true,
    importBots: true,
    importRepoInitScripts: false,
    clearCacheAfter: true,
  })
  assert.equal(applyRes.receipt.projectsAdded, 1)
  assert.equal(applyRes.receipt.sessionsImported, 1)
  assert.equal(applyRes.receipt.botsCreated, 1)
  assert.equal(applyRes.receipt.repoInitScriptsSaved, 0)
  assert.equal(applyRes.receipt.cacheCleared, true)

  // PreviewId is consumed after apply
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'migration.apply',
        previewId: scanRes.previewId,
        importProjects: true,
        importSessions: false,
        importBots: false,
        importRepoInitScripts: false,
      }),
    { code: 'not_found' },
  )

  // 6. Inspect offline Bot .zip + explicit grants validation
  const offlineRes = await service.handle(0, 16, {
    action: 'migration.inspectOffline',
    targetPath: '/Users/dev/Downloads/release-bot.zip',
  })
  assert.equal(offlineRes.isBotOnly, true)
  assert.equal(offlineRes.targetName, 'release-bot.zip')
  assert.equal(offlineRes.bots[0].zipTraversalRejectedCount, 1)
  assert.equal(offlineRes.bots[0].workspaceFileCount, 3)
  assert.equal(offlineRes.projects.length, 2)

  // Unknown project path in grant is rejected
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'migration.apply',
        previewId: offlineRes.previewId,
        importProjects: false,
        importSessions: false,
        importBots: true,
        importRepoInitScripts: false,
        botOverrides: [
          {
            botId: 'zip-bot-1',
            grants: [{ path: '/etc/passwd', access: 'read' }],
          },
        ],
      }),
    { code: 'invalid_request' },
  )

  // Valid explicit project grants map 'read' -> 'read' and 'write' -> 'full'
  await service.handle(0, 18, {
    action: 'migration.apply',
    previewId: offlineRes.previewId,
    importProjects: false,
    importSessions: false,
    importBots: true,
    importRepoInitScripts: false,
    botOverrides: [
      {
        botId: 'zip-bot-1',
        name: 'Release Bot 2',
        handle: 'release-bot-2',
        grants: [
          { path: '/Users/dev/code/Kettu', access: 'write' },
          { path: '/Users/dev/code/Docs', access: 'read' },
        ],
      },
    ],
  })
  const lastApplyCall = calls.filter(([m]) => m === 'migration.apply').at(-1)
  assert.equal(lastApplyCall[1].offlineHandle, 'secret-host-offline-handle-1')
  assert.deepEqual(lastApplyCall[1].options.botOverrides[0].grants, [
    {
      kind: 'project',
      hostId: null,
      path: '/Users/dev/code/Kettu',
      name: 'Kettu',
      level: 'full',
    },
    {
      kind: 'project',
      hostId: null,
      path: '/Users/dev/code/Docs',
      name: 'Docs',
      level: 'read',
    },
  ])

  // 7. Session Import 2.0: discover -> preview -> importSession (cwd_missing + overrideCwd + fork + continueWithAgent) -> importBatch -> registerConfigDir
  const disc = await service.handle(0, 19, {
    action: 'migration.discoverSessions',
    hideImported: true,
    limit: 50,
  })
  assert.equal(disc.sessions.length, 2)
  assert.equal(disc.unregisteredConfigDirs.length, 1)
  assert.equal(disc.continueAgents.length, 2) // disabled gemini filtered out

  const prev = await service.handle(0, 20, {
    action: 'migration.previewSession',
    dedupeKey: 'claude-code\0/Users/dev/.claude-work\0s-1',
    harnessId: 'claude-code',
    nativeSessionId: 's-1',
  })
  assert.equal(prev.preview.recentTurns.length, 2)

  // cwd_missing returns structured response instead of throwing
  const missingRes = await service.handle(0, 21, {
    action: 'migration.importSession',
    dedupeKey: 'codex\0\0s-missing',
    harnessId: 'codex',
    acpSessionId: 's-missing',
  })
  assert.equal(missingRes.ok, false)
  assert.equal(missingRes.needsOverrideCwd, true)
  assert.equal(missingRes.missingCwd, '/Users/dev/code/deleted-dir')

  // Non-Error cwd_missing falls back cleanly via toSafeErrorCode(..., 'request_failed')
  const rawMissingRes = await service.handle(0, 211, {
    action: 'migration.importSession',
    harnessId: 'codex',
    acpSessionId: 's-missing-raw',
  })
  assert.equal(rawMissingRes.ok, false)
  assert.equal(rawMissingRes.needsOverrideCwd, true)
  assert.equal(rawMissingRes.missingCwd, '/Users/dev/code/raw-missing')
  assert.equal(rawMissingRes.message, 'request_failed')

  // Retry with overrideCwd succeeds
  const retryRes = await service.handle(0, 22, {
    action: 'migration.importSession',
    dedupeKey: 'codex\0\0s-missing',
    harnessId: 'codex',
    acpSessionId: 's-missing',
    overrideCwd: '/Users/dev/code/Kettu',
  })
  assert.equal(retryRes.ok, true)
  assert.equal(retryRes.session.projectPath, '/Users/dev/code/Kettu')

  // Fork copy & Continue with another Agent (Tier C replica)
  const forkRes = await service.handle(0, 23, {
    action: 'migration.importSession',
    dedupeKey: 'codex\0\0s-missing',
    harnessId: 'codex',
    acpSessionId: 's-missing',
    fork: true,
    noProject: true,
  })
  assert.equal(forkRes.ok, true)
  assert.equal(forkRes.session.scratch, true)

  const continueRes = await service.handle(0, 24, {
    action: 'migration.importSession',
    dedupeKey: 'claude-code\0/Users/dev/.claude-work\0s-1',
    harnessId: 'claude-code',
    acpSessionId: 's-1',
    continueWithAgentId: 'codex',
  })
  assert.equal(continueRes.ok, true)
  assert.equal(continueRes.session.agentId, 'codex')

  // Batch import
  const batchRes = await service.handle(0, 25, {
    action: 'migration.importBatch',
    items: [
      {
        dedupeKey: 'claude-code\0/Users/dev/.claude-work\0s-1',
        acpSessionId: 's-1',
      },
      {
        dedupeKey: 'codex\0\0s-missing',
        acpSessionId: 's-missing',
      },
    ],
    concurrency: 4,
  })
  assert.equal(batchRes.importedCount, 1)
  assert.equal(batchRes.failedCount, 1)
  assert.equal(batchRes.results[1].error.needsOverrideCwd, true)

  // Register isolated config dir
  const regRes = await service.handle(0, 26, {
    action: 'migration.registerConfigDir',
    harnessId: 'claude-code',
    configDir: '/Users/dev/.claude-work',
  })
  assert.equal(regRes.agentId, 'claude-code:work')
  assert.equal(regRes.alreadyRegistered, false)

  // 8. Cancel scan explicitly + close() cancels in-flight scans and rejects further calls
  const cancelRes = await service.handle(0, 27, {
    action: 'migration.cancelScan',
    scanId: 'scan-cancel-me',
  })
  assert.equal(cancelRes.cancelled, true)

  const slowPromise = service
    .handle(0, 28, { action: 'migration.scan', scanId: 'slow-scan', source: 'orca' })
    .catch(() => 'cancelled')
  await service.close()
  if (releaseSlowScan) releaseSlowScan()
  await slowPromise

  const cancelCalls = calls.filter(
    ([m, p]) => m === 'migration.cancelScan' && p.scanId === 'slow-scan',
  )
  assert.equal(cancelCalls.length, 1, 'close() must cancel active scans')

  await assert.rejects(() => service.handle(0, 29, { action: 'migration.detect' }), {
    code: 'operation_restricted',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const toImportPath = (filePath) => JSON.stringify(filePath.replace(/\\/g, '/'))

  const { module } = await runnerImport('\0virtual:live-migration-entry', {
    resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
    plugins: [
      {
        name: 'kettu-test-live-migration-entry',
        resolveId(source) {
          return source === '\0virtual:live-migration-entry' ? source : null
        },
        load(id) {
          if (id !== '\0virtual:live-migration-entry') return null
          return `export { MigrationService, isMigrationAction } from ${toImportPath(path.join(previewDir, 'live-migration.ts'))}\n`
        },
      },
    ],
    logLevel: 'silent',
  })
  await verifyMigrationService(module)
  console.log('Live migration service checks passed.')
}
