// Run alone with `node native/desktop/preview/live-admin.test.mjs` or pass the bundled class.
// Mock-only verification: never touches real user data, host files, or external agents.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { verifyLiveAdminStorage } from './live-admin-storage.test.mjs'
import { verifyArchivedSettings } from './live-admin-archives.test.mjs'

const SECRET_HOME = '/Users/secret-owner-991/private-vault'
const SECRET_API_KEY = 'sk-admin-canary-44810'
const SECRET_BEARER = 'Bearer eyJhbGciOiJIUzI1NiJ9.canarytoken99'
const SECRET_BOT_ID = 'bot-internal-secret-7731'
const ART_1 = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const ART_2 = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
const ART_MISSING = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5'

function assertNoSecrets(value) {
  const serialized = JSON.stringify(value)
  for (const forbidden of [
    SECRET_HOME,
    'secret-owner-991',
    'private-vault',
    SECRET_API_KEY,
    SECRET_BEARER,
    SECRET_BOT_ID,
    'rawSecret',
    'tokenHeader',
    'fake-agent',
  ]) {
    assert.ok(
      !serialized.includes(forbidden),
      `Projected payload must never contain sensitive or disallowed marker: ${forbidden}`,
    )
  }
  return value
}

export async function verifyLiveAdmin(AdminService) {
  const calls = []
  const emitted = []

  let detectedPrograms = ['claude-code', 'codex', 'fake-agent', 'codex', 'not-a-harness']
  let projectConsents = [
    {
      folder: `${SECRET_HOME}/work/alpha`,
      path: `${SECRET_HOME}/work/alpha`,
      name: 'Alpha App',
      status: 'allowed',
      all: true,
      allowedCount: 3,
      skippedCount: 0,
      harnesses: ['claude-code', 'fake-agent', 'codex'],
      hasMcp: true,
      rawSecret: SECRET_API_KEY,
    },
    {
      folder: `${SECRET_HOME}/work/beta`,
      path: `${SECRET_HOME}/work/beta`,
      name: `Beta api_key=${SECRET_API_KEY}`,
      status: 'mixed',
      all: false,
      allowedCount: 1,
      skippedCount: 2,
      harnesses: ['opencode'],
      hasMcp: false,
      tokenHeader: SECRET_BEARER,
    },
  ]
  let artifactConsents = [
    {
      artifactId: ART_1,
      title: 'Release Dashboard\nOverview',
      project: `${SECRET_HOME}/work/alpha`,
      capabilities: ['files', 'sample', 'unknown_cap'],
      agent: 'Codex',
      rawSecret: SECRET_API_KEY,
    },
    {
      artifactId: ART_2,
      title: `Secret ${SECRET_BEARER}`,
      project: `${SECRET_HOME}/work/beta`,
      capabilities: ['files'],
      agent: 'ShouldBeIgnored',
    },
  ]
  let archivedStats = {
    total: 14,
    topLevel: 9,
    lastUserStartedAt: 1_700_000_500_000,
    byProject: {
      [`${SECRET_HOME}/work/alpha`]: 8,
      [`${SECRET_HOME}/work/beta`]: 4,
      [`${SECRET_HOME}/work/empty`]: 0,
    },
    byProjectTopLevel: {
      [`${SECRET_HOME}/work/alpha`]: 5,
      [`${SECRET_HOME}/work/beta`]: 3,
    },
    byBot: {
      [SECRET_BOT_ID]: { mainChats: 2, workSessions: 3 },
    },
  }

  let failMethod = null

  const ctx = {
    profile: 'test',
    locale: () => 'en',
    cloud: () => false,
    emit: (id, data) => emitted.push({ id, data }),
    port: {
      async request(method, params) {
        calls.push({ method, params })
        if (failMethod === method) {
          const err = new Error(`boom ${SECRET_API_KEY}`)
          err.name = 'PortRequestError'
          err.code = 'agent_unavailable'
          throw err
        }
        switch (method) {
          case 'agents.detectedPrograms':
            return detectedPrograms
          case 'projectConfig.consents':
            return projectConsents
          case 'projectConfig.allow': {
            const target = projectConsents.find((row) => row.folder === params.folder)
            assert.ok(target)
            target.status = 'allowed'
            target.all = true
            target.allowedCount += target.skippedCount
            target.skippedCount = 0
            return undefined
          }
          case 'projectConfig.reset': {
            const folder = params?.folder
            projectConsents = projectConsents.filter((row) => row.folder !== folder)
            return undefined
          }
          case 'artifacts.consents':
            return artifactConsents
          case 'artifacts.revokeConsent': {
            const id = params?.id
            artifactConsents = artifactConsents.filter((row) => row.artifactId !== id)
            return undefined
          }
          case 'sessions.archivedStats':
            return archivedStats
          default:
            throw new Error(`Unexpected host method: ${method}`)
        }
      },
    },
  }

  const service = new AdminService(ctx)
  let token = 0

  // 1. Harnesses: filters fake-agent & unknown ids, deduplicates.
  const harnesses = assertNoSecrets(await service.handle(0, ++token, { action: 'harnesses' }))
  assert.deepEqual(harnesses, { action: 'harnesses', programs: ['claude-code', 'codex'] })

  // 2. Project consents: opaque handle, safe folder hint, sanitizes sensitive names, never leaks raw folder.
  const pc1 = assertNoSecrets(await service.handle(0, ++token, { action: 'projectConsents' }))
  assert.equal(pc1.action, 'projectConsents')
  assert.equal(pc1.revision, 1)
  assert.equal(pc1.items.length, 2)
  assert.match(pc1.items[0].id, /^pc_[0-9a-f]{16}$/)
  assert.equal(pc1.items[0].name, 'Alpha App')
  assert.equal(pc1.items[0].folderHint, 'work/alpha')
  assert.deepEqual(pc1.items[0].harnesses, ['claude-code', 'codex'])
  assert.equal(pc1.items[1].name, 'beta')
  assert.equal(pc1.items[1].folderHint, 'work/beta')

  // Reject unconfirmed, missing/stale revision, wildcard, or disallowed grant/delete actions.
  for (const bad of [
    null,
    {},
    { action: 'allowProjectConsent', id: pc1.items[0].id, confirmed: true, expectedRevision: 1 },
    { action: 'cleanStorage', confirmed: true },
    { action: 'deleteArchived', confirmed: true },
    { action: 'harnesses', extra: true },
    { action: 'resetProjectConsent', id: pc1.items[0].id, confirmed: false, expectedRevision: 1 },
    { action: 'resetProjectConsent', id: pc1.items[0].id, confirmed: true },
    { action: 'resetProjectConsent', id: '*', confirmed: true, expectedRevision: 1 },
    { action: 'resetProjectConsent', id: 'all', confirmed: true, expectedRevision: 1 },
    { action: 'revokeArtifactConsent', id: 'not-an-art', confirmed: true, expectedRevision: 1 },
  ]) {
    await assert.rejects(() => service.handle(0, ++token, bad), { name: 'PreviewError' })
  }

  // Stale revision rejected with conflict without calling host reset.
  const callsBeforeConflict = calls.length
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'resetProjectConsent',
        id: pc1.items[0].id,
        confirmed: true,
        expectedRevision: 99,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeConflict)

  // Reset re-reads host consents, verifies exact folder, calls projectConfig.reset, then re-reads.
  calls.length = 0
  const pcAfterReset = assertNoSecrets(
    await service.handle(0, ++token, {
      action: 'resetProjectConsent',
      id: pc1.items[0].id,
      confirmed: true,
      expectedRevision: pc1.revision,
    }),
  )
  assert.equal(pcAfterReset.action, 'resetProjectConsent')
  assert.equal(pcAfterReset.revision, 2)
  assert.equal(pcAfterReset.items.length, 1)
  assert.equal(pcAfterReset.items[0].folderHint, 'work/beta')
  assert.deepEqual(
    calls.map((c) => c.method),
    ['projectConfig.consents', 'projectConfig.reset', 'projectConfig.consents'],
  )
  assert.deepEqual(calls[1].params, { folder: `${SECRET_HOME}/work/alpha` })

  // Granting host project permissions requires an explicitly enabled local context.
  const local = new AdminService(ctx, { localProjectApproval: true })
  const review = await local.handle(0, ++token, { action: 'projectConsents' })
  const grant = {
    action: 'allowProjectConsent',
    id: review.items[0].id,
    expectedRevision: review.revision,
    confirmed: true,
  }
  await assert.rejects(
    () => service.handle(0, ++token, { ...grant, expectedRevision: pcAfterReset.revision }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(() => local.handle(0, ++token, { ...grant, confirmed: false }), {
    name: 'PreviewError',
  })
  await assert.rejects(
    () => local.handle(0, ++token, { ...grant, folder: projectConsents[0].folder }),
    { name: 'PreviewError' },
  )
  projectConsents[0].skippedCount = 3
  await assert.rejects(() => local.handle(0, ++token, grant), { code: 'conflict' })
  projectConsents[0].skippedCount = 2
  local.receive({ type: 'projectConfig.consentsChanged' })
  await assert.rejects(() => local.handle(0, ++token, grant), { code: 'conflict' })
  assert.equal(calls.filter((c) => c.method === 'projectConfig.allow').length, 0)
  grant.expectedRevision = (await local.handle(0, ++token, { action: 'projectConsents' })).revision
  const granted = assertNoSecrets(await local.handle(0, ++token, grant))
  assert.equal(granted.items[0].status, 'allowed')
  assert.deepEqual(
    calls.filter((c) => c.method === 'projectConfig.allow').map((c) => c.params),
    [{ folder: projectConsents[0].folder }],
  )
  await assert.rejects(() => local.handle(0, ++token, grant), { code: 'conflict' })
  await local.close()
  emitted.length = 0

  // If the folder disappeared on host before reset, re-verification rejects with not_found and never resets.
  const remainingId = pcAfterReset.items[0].id
  projectConsents = []
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'resetProjectConsent',
        id: remainingId,
        confirmed: true,
        expectedRevision: pcAfterReset.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  assert.deepEqual(
    calls.map((c) => c.method),
    ['projectConfig.consents'],
  )

  // 3. Artifact consents: projects safely, ignores agent when sample not granted, re-verifies before revoke.
  const ac1 = assertNoSecrets(await service.handle(0, ++token, { action: 'artifactConsents' }))
  assert.equal(ac1.action, 'artifactConsents')
  assert.equal(ac1.revision, 1)
  assert.equal(ac1.items.length, 2)
  assert.deepEqual(ac1.items[0], {
    id: ART_1,
    title: 'Release Dashboard Overview',
    projectLabel: 'work/alpha',
    capabilities: ['files', 'sample'],
    agent: 'Codex',
  })
  assert.deepEqual(ac1.items[1], {
    id: ART_2,
    title: 'Untitled artifact',
    projectLabel: 'work/beta',
    capabilities: ['files'],
    agent: null,
  })

  // An old button cannot revoke newly changed permissions for the same ID.
  const other = new AdminService(ctx)
  const read = await other.handle(0, ++token, { action: 'artifactConsents' })
  const revoke = {
    action: 'revokeArtifactConsent',
    id: ART_1,
    confirmed: true,
    expectedRevision: read.revision,
  }
  const previous = artifactConsents[0].capabilities
  artifactConsents[0].capabilities = ['files']
  await assert.rejects(() => other.handle(0, ++token, revoke), { code: 'conflict' })
  artifactConsents[0].capabilities = previous
  const pending = other.handle(0, ++token, revoke)
  other.receive({ type: 'artifacts.consentsChanged' })
  await assert.rejects(pending, { code: 'conflict' })
  await assert.rejects(() => other.handle(0, ++token, revoke), { code: 'conflict' })
  assert.equal(calls.filter((call) => call.method === 'artifacts.revokeConsent').length, 0)
  await other.close()

  // Unknown artifact id not in last-read snapshot is rejected with not_found.
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'revokeArtifactConsent',
        id: ART_MISSING,
        confirmed: true,
        expectedRevision: ac1.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // Confirmed revoke re-checks live host consents, revokes, and re-reads fresh list.
  calls.length = 0
  const acAfterRevoke = assertNoSecrets(
    await service.handle(0, ++token, {
      action: 'revokeArtifactConsent',
      id: ART_1,
      confirmed: true,
      expectedRevision: ac1.revision,
    }),
  )
  assert.equal(acAfterRevoke.action, 'revokeArtifactConsent')
  assert.equal(acAfterRevoke.revision, 2)
  assert.equal(acAfterRevoke.items.length, 1)
  assert.equal(acAfterRevoke.items[0].id, ART_2)
  assert.deepEqual(
    calls.map((c) => c.method),
    ['artifacts.consents', 'artifacts.revokeConsent', 'artifacts.consents'],
  )
  assert.deepEqual(calls[1].params, { id: ART_1 })

  // If artifact consent vanished before revoke, re-check rejects with not_found without revoking.
  artifactConsents = []
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'revokeArtifactConsent',
        id: ART_2,
        confirmed: true,
        expectedRevision: acAfterRevoke.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  assert.deepEqual(
    calls.map((c) => c.method),
    ['artifacts.consents'],
  )

  // 4. Storage stats: read-only, strips full paths and bot IDs, filters zero-count projects.
  const storage = assertNoSecrets(await service.handle(0, ++token, { action: 'storageStats' }))
  assert.deepEqual(storage, {
    action: 'storageStats',
    stats: {
      total: 14,
      topLevel: 9,
      lastUserStartedAt: 1_700_000_500_000,
      projectCount: 2,
      projects: [
        { label: 'work/alpha', total: 8, topLevel: 5 },
        { label: 'work/beta', total: 4, topLevel: 3 },
      ],
      botMainChats: 2,
      botWorkSessions: 3,
    },
  })

  // 5. Never catches host failures and pretends success with an empty list.
  for (const [method, action] of [
    ['agents.detectedPrograms', 'harnesses'],
    ['projectConfig.consents', 'projectConsents'],
    ['artifacts.consents', 'artifactConsents'],
    ['sessions.archivedStats', 'storageStats'],
  ]) {
    failMethod = method
    await assert.rejects(() => service.handle(0, ++token, { action }), {
      name: 'PortRequestError',
      code: 'agent_unavailable',
    })
  }
  failMethod = null

  // 6. Push invalidation events emit safe branch change notices.
  emitted.length = 0
  service.receive({
    type: 'projectConfig.consentsChanged',
    folder: `${SECRET_HOME}/x`,
    action: 'reset',
  })
  service.receive({ type: 'artifacts.consentsChanged' })
  assertNoSecrets(emitted)
  assert.deepEqual(emitted, [
    { id: 0, data: { action: 'changed', branch: 'projectConsents' } },
    { id: 0, data: { action: 'changed', branch: 'artifactConsents' } },
  ])

  // 7. Close blocks future requests and push emissions.
  await service.close()
  emitted.length = 0
  service.receive({ type: 'artifacts.consentsChanged' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, ++token, { action: 'harnesses' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  // 8. Controlled GPUI profile storage scan & safe regenerable cache cleanup.
  await verifyLiveAdminStorage(AdminService)
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-admin.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAdmin(module.AdminService)
  const sessions = await runnerImport(path.join(import.meta.dirname, 'live-sessions.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  const search = await runnerImport(path.join(import.meta.dirname, 'live-search.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  const services = await runnerImport(path.join(import.meta.dirname, 'live-services.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyArchivedSettings({
    ...sessions.module,
    SearchService: search.module.SearchService,
    LiveServices: services.module.LiveServices,
  })
  console.log('Live admin checks passed.')
}
