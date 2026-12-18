// Run alone with `node native/desktop/preview/live-memory.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'sk-memory-canary-99812'
const AUTHORIZED_PROJECT = path.resolve('authorized-repo')
const SECOND_PROJECT = path.resolve('second-repo')
const UNAUTHORIZED_PROJECT = path.resolve('unauthorized-secret-repo')

function makeEntry(overrides = {}) {
  return {
    id: 'use-pnpm',
    title: 'Use pnpm in this workspace',
    description: 'Run pnpm instead of npm for scripts.',
    body: 'Always run `pnpm test` and `pnpm typecheck`.',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    source: { agentId: 'codex', sessionId: `sess-internal-${SECRET}` },
    readOnly: false,
    externalUrl: 'https://memory.example.com/entries/use-pnpm',
    secretLeak: SECRET,
    rawToken: SECRET,
    ...overrides,
  }
}

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

export async function verifyLiveMemory(MemoryService, PortRequestError, PreviewError) {
  const calls = []
  const emitted = []
  let enabled = true
  let failOverview = false
  let rejectSecretOnSave = false

  const authorizedProjects = new Map([
    [AUTHORIZED_PROJECT, AUTHORIZED_PROJECT],
    [SECOND_PROJECT, SECOND_PROJECT],
  ])

  const globalStore = new Map([
    [
      'pref-zh',
      makeEntry({
        id: 'pref-zh',
        title: 'Reply in Chinese',
        description: 'User prefers concise Chinese answers.',
        body: 'Keep responses short and direct.',
        updatedAt: 1_700_000_050_000,
        source: { agentId: null, sessionId: null },
        externalUrl: 'https://user:pass@memory.example.com/should-drop',
      }),
    ],
    [
      'ro-entry',
      makeEntry({
        id: 'ro-entry',
        title: 'Managed org policy',
        description: 'Synced from external provider.',
        body: 'Read-only policy text.',
        updatedAt: 1_700_000_040_000,
        readOnly: true,
        source: { agentId: 'fake-agent', sessionId: 'sess-fake' },
        externalUrl: 'javascript:alert(1)',
      }),
    ],
    [
      'ts-style',
      makeEntry({
        id: 'ts-style',
        title: 'TypeScript conventions',
        description: 'Strict TypeScript without semicolons.',
        body: 'Single quotes and no semicolons.',
        updatedAt: 1_700_000_030_000,
      }),
    ],
  ])

  const projectStore = new Map([
    [
      AUTHORIZED_PROJECT,
      new Map([
        [
          'build-steps',
          makeEntry({
            id: 'build-steps',
            title: 'Build desktop safely',
            description: 'Main thread runs cargo test.',
            body: 'Use rustfmt --edition 2024 on single files.',
            updatedAt: 1_700_000_060_000,
          }),
        ],
        [
          'ro-proj',
          makeEntry({
            id: 'ro-proj',
            title: 'Locked project fact',
            description: 'Cannot be modified.',
            body: 'Immutable.',
            updatedAt: 1_700_000_020_000,
            readOnly: true,
          }),
        ],
      ]),
    ],
    [SECOND_PROJECT, new Map()],
  ])

  function storeFor(scope) {
    if (scope.layer === 'global') return globalStore
    if (scope.layer === 'project') {
      const store = projectStore.get(scope.project)
      if (!store)
        throw makePortError(PortRequestError, { code: 'not_found', message: 'No project' })
      return store
    }
    throw makePortError(PortRequestError, { code: 'forbidden', message: `Bot denied ${SECRET}` })
  }

  const ctx = {
    project(rawPath) {
      if (typeof rawPath !== 'string' || !rawPath) {
        throw new PreviewError('invalid_path')
      }
      const canonical = authorizedProjects.get(rawPath)
      if (!canonical) throw new PreviewError('project_unavailable')
      return canonical
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'memory.overview': {
            if (failOverview) throw new Error(`disk failure ${SECRET}`)
            return {
              enabled,
              global: [...globalStore.values()],
              projects: [
                {
                  path: AUTHORIZED_PROJECT,
                  name: 'Authorized Repo',
                  count: projectStore.get(AUTHORIZED_PROJECT).size,
                },
                {
                  path: SECOND_PROJECT,
                  name: 'Second Repo',
                  count: 0,
                },
                {
                  path: UNAUTHORIZED_PROJECT,
                  name: `Secret Repo ${SECRET}`,
                  count: 9,
                },
              ],
              importable: 2,
              providers: {
                defaultBackend: 'builtin',
                layerOverrides: { bot: 'plugin:p0123456789ab:ext' },
              },
              availableBackends: [
                {
                  id: 'plugin:p0123456789ab:ext',
                  pluginId: 'p0123456789ab',
                  backendId: 'ext',
                  name: 'External Cloud',
                  layers: ['global', 'project'],
                  capabilities: {
                    semanticSearch: true,
                    write: true,
                    update: true,
                    delete: true,
                    sessionContext: true,
                  },
                  state: 'needs_setup',
                  statusText: `Missing key ${SECRET}`,
                },
              ],
              layers: {
                global: {
                  backendId: 'builtin',
                  overridden: false,
                  state: 'ready',
                  capabilities: {
                    semanticSearch: false,
                    write: true,
                    update: true,
                    delete: true,
                    sessionContext: true,
                  },
                },
                project: {
                  backendId: 'plugin:p0123456789ab:ext',
                  overridden: true,
                  state: 'needs_setup',
                  capabilities: {
                    semanticSearch: true,
                    write: true,
                    update: true,
                    delete: true,
                    sessionContext: true,
                  },
                  error: `API token invalid: ${SECRET}`,
                  statusText: `Config path ${SECRET}`,
                },
                bot: {
                  backendId: 'plugin:p0123456789ab:ext',
                  overridden: true,
                  state: 'error',
                  capabilities: null,
                  error: `Bot leak ${SECRET}`,
                },
              },
            }
          }
          case 'memory.query': {
            const store = storeFor(params.scope)
            const q = (params.query ?? '').trim().toLowerCase()
            const all = [...store.values()]
              .filter(
                (entry) =>
                  !q ||
                  `${entry.title}\n${entry.description}\n${entry.body}`.toLowerCase().includes(q),
              )
              .sort((a, b) => b.updatedAt - a.updatedAt)
            const offset = params.offset ?? 0
            const limit = params.limit ?? 20
            const items = all.slice(offset, offset + limit)
            return {
              items,
              hasMore: offset + items.length < all.length,
              total: all.length,
              mode: 'keyword',
            }
          }
          case 'memory.get': {
            const store = storeFor(params.scope)
            return store.get(params.id) ?? null
          }
          case 'memory.save': {
            if (rejectSecretOnSave) {
              throw makePortError(PortRequestError, {
                code: 'invalid_params',
                message: `Secret detected: ${SECRET}`,
                data: { reason: 'memory_secret' },
              })
            }
            const store = storeFor(params.scope)
            const id = params.id ?? `entry-${store.size + 1}`
            const existing = store.get(id)
            const now = (existing?.updatedAt ?? 1_700_000_090_000) + 1_000
            const saved = {
              id,
              title: params.draft.title,
              description: params.draft.description,
              body: params.draft.body,
              createdAt: existing?.createdAt ?? now,
              updatedAt: now,
              source: { agentId: null, sessionId: null },
              secretLeak: SECRET,
            }
            store.set(id, saved)
            return saved
          }
          case 'memory.remove': {
            const store = storeFor(params.scope)
            if (!store.delete(params.id)) {
              throw makePortError(PortRequestError, { code: 'not_found', message: 'Missing' })
            }
            return undefined
          }
          case 'memory.moveToGlobal': {
            const pStore = projectStore.get(params.project)
            const existing = pStore?.get(params.id)
            if (!existing) {
              throw makePortError(PortRequestError, { code: 'not_found', message: 'Missing' })
            }
            pStore.delete(params.id)
            const moved = {
              ...existing,
              id: `moved-${existing.id}`,
              updatedAt: existing.updatedAt + 5_000,
              secretLeak: SECRET,
            }
            globalStore.set(moved.id, moved)
            return moved
          }
          case 'memory.setEnabled': {
            enabled = params.enabled
            return undefined
          }
          default:
            throw new Error(`Unexpected method: ${method}`)
        }
      },
    },
    emit(id, data) {
      const json = JSON.stringify(data)
      assert.ok(!json.includes(SECRET), 'Emitted event leaked secret')
      emitted.push({ id, data })
    },
  }

  const service = new MemoryService(ctx)

  // 1. Strict request validation, bot-layer rejection, unauthorized path rejection, explicit confirmations.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'setProviders' }, 'unsupported_op'],
    [{ action: 'import' }, 'unsupported_op'],
    [{ action: 'overview', extra: 1 }, 'unexpected_field'],
    [{ action: 'query', scope: { layer: 'bot', botId: 'bot-1' } }, 'operation_restricted'],
    [
      { action: 'get', scope: { layer: 'bot', botId: 'bot-1' }, id: 'pref-zh' },
      'operation_restricted',
    ],
    [
      {
        action: 'save',
        scope: { layer: 'bot', botId: 'bot-1' },
        title: 'x',
        description: '',
        body: '',
      },
      'operation_restricted',
    ],
    [
      {
        action: 'remove',
        scope: { layer: 'bot', botId: 'bot-1' },
        id: 'pref-zh',
        confirmed: true,
      },
      'operation_restricted',
    ],
    [
      { action: 'query', scope: { layer: 'project', project: UNAUTHORIZED_PROJECT } },
      'project_unavailable',
    ],
    [{ action: 'query', scope: { layer: 'project', project: '../etc' } }, 'project_unavailable'],
    [{ action: 'query', scope: { layer: 'project', project: '' } }, 'invalid_path'],
    [{ action: 'query', scope: { layer: 'global', extra: true } }, 'unexpected_field'],
    [{ action: 'query', scope: { layer: 'global' }, limit: 0 }, 'invalid_request'],
    [{ action: 'query', scope: { layer: 'global' }, limit: 101 }, 'invalid_request'],
    [{ action: 'query', scope: { layer: 'global' }, offset: -1 }, 'invalid_request'],
    [{ action: 'query', scope: { layer: 'global' }, query: 'bad\u0000q' }, 'invalid_request'],
    [{ action: 'get', scope: { layer: 'global' }, id: '../escape' }, 'invalid_request'],
    [
      { action: 'save', scope: { layer: 'global' }, title: '   ', description: '', body: '' },
      'empty_text',
    ],
    [
      // Missing body/description must be rejected to prevent partial overwrite of invisible fields.
      { action: 'save', scope: { layer: 'global' }, id: 'pref-zh', title: 'Only title' },
      'invalid_request',
    ],
    [
      {
        action: 'save',
        scope: { layer: 'global' },
        title: 'a'.repeat(81),
        description: '',
        body: '',
      },
      'text_too_long',
    ],
    [
      {
        action: 'save',
        scope: { layer: 'global' },
        title: 'ok',
        description: 'd'.repeat(201),
        body: '',
      },
      'text_too_long',
    ],
    [
      {
        action: 'save',
        scope: { layer: 'global' },
        title: 'ok',
        description: '',
        body: 'b'.repeat(8_001),
      },
      'text_too_long',
    ],
    [
      { action: 'remove', scope: { layer: 'global' }, id: 'pref-zh', confirmed: false },
      'invalid_request',
    ],
    [{ action: 'remove', scope: { layer: 'global' }, id: 'pref-zh' }, 'invalid_request'],
    [
      { action: 'moveToGlobal', project: AUTHORIZED_PROJECT, id: 'build-steps', confirmed: false },
      'invalid_request',
    ],
    [
      { action: 'moveToGlobal', project: UNAUTHORIZED_PROJECT, id: 'build-steps', confirmed: true },
      'project_unavailable',
    ],
    [{ action: 'setEnabled', enabled: false }, 'invalid_request'],
    [{ action: 'setEnabled', enabled: false, confirmed: false }, 'invalid_request'],
    [{ action: 'setEnabled', enabled: 'no', confirmed: true }, 'invalid_request'],
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(2, 1, bad), { name: 'PreviewError', code })
    assert.equal(calls.length, before, `Rejected input must not call host: ${JSON.stringify(bad)}`)
  }

  // 2. Overview filters unauthorized projects, strips bot layer & raw plugin error/status secrets.
  const ov = await service.handle(2, 2, { action: 'overview' })
  const ovJson = JSON.stringify(ov)
  assert.ok(!ovJson.includes(SECRET), 'Overview leaked secret')
  assert.ok(!ovJson.includes(UNAUTHORIZED_PROJECT), 'Overview leaked unauthorized project')
  assert.equal(ov.action, 'overview')
  assert.equal(ov.enabled, true)
  assert.equal(ov.importable, 2)
  assert.equal(ov.globalCount, 3)
  assert.deepEqual(
    ov.projects.map((p) => p.path),
    [AUTHORIZED_PROJECT, SECOND_PROJECT],
  )
  assert.equal(ov.layers.global.backendId, 'builtin')
  assert.equal(ov.layers.global.state, 'ready')
  assert.equal(ov.layers.project.external, true)
  assert.equal(ov.layers.project.backendName, 'External Cloud')
  assert.equal(ov.layers.project.state, 'needs_setup')
  assert.equal('bot' in ov.layers, false, 'Bot layer must not be exposed')
  assert.equal('error' in ov.layers.project, false, 'Raw plugin error must not be exposed')

  // 3. Query supports search + pagination and projects only whitelisted entry fields.
  const page1 = await service.handle(0, 3, {
    action: 'query',
    scope: { layer: 'global' },
    offset: 0,
    limit: 2,
  })
  const p1Json = JSON.stringify(page1)
  assert.ok(!p1Json.includes(SECRET), 'Query leaked canary secret')
  assert.ok(!p1Json.includes('user:pass@'), 'Query leaked credentialed URL')
  assert.ok(!p1Json.includes('javascript:'), 'Query leaked javascript URL')
  assert.ok(!p1Json.includes('fake-agent'), 'Query leaked fake-agent')
  assert.equal(page1.items.length, 2)
  assert.equal(page1.hasMore, true)
  assert.equal(page1.total, 3)
  assert.equal(page1.mode, 'keyword')
  assert.equal(page1.items[0].id, 'pref-zh')
  assert.equal(page1.items[0].externalUrl, undefined)
  assert.equal(page1.items[1].id, 'ro-entry')
  assert.equal(page1.items[1].readOnly, true)
  assert.equal(page1.items[1].sourceAgentId, null)

  const page2 = await service.handle(0, 4, {
    action: 'query',
    scope: { layer: 'global' },
    offset: 2,
    limit: 2,
  })
  assert.equal(page2.items.length, 1)
  assert.equal(page2.hasMore, false)
  assert.equal(page2.items[0].id, 'ts-style')
  assert.equal(page2.items[0].sourceAgentId, 'codex')
  assert.equal(page2.items[0].externalUrl, 'https://memory.example.com/entries/use-pnpm')

  const searched = await service.handle(0, 5, {
    action: 'query',
    scope: { layer: 'global' },
    query: 'semicolons',
  })
  assert.deepEqual(
    searched.items.map((item) => item.id),
    ['ts-style'],
  )

  // 4. Get single entry and missing entry.
  const got = await service.handle(1, 6, {
    action: 'get',
    scope: { layer: 'project', project: AUTHORIZED_PROJECT },
    id: 'build-steps',
  })
  assert.equal(got.entry.id, 'build-steps')
  assert.ok(!JSON.stringify(got).includes(SECRET))

  const missing = await service.handle(1, 7, {
    action: 'get',
    scope: { layer: 'global' },
    id: 'does-not-exist',
  })
  assert.equal(missing.entry, null)

  // 5. Create, update, stale-write conflict, read-only refusal, and host secret refusal.
  const created = await service.handle(0, 8, {
    action: 'save',
    scope: { layer: 'global' },
    title: 'Prefer small diffs',
    description: 'Keep patches tight.\nNo unrelated edits.',
    body: 'Avoid reformatting untouched files.',
  })
  assert.equal(created.created, true)
  assert.equal(created.entry.description, 'Keep patches tight. No unrelated edits.')
  assert.ok(!JSON.stringify(created).includes(SECRET))

  await assert.rejects(
    () =>
      service.handle(0, 9, {
        action: 'save',
        scope: { layer: 'global' },
        id: created.entry.id,
        title: 'Stale update',
        description: '',
        body: '',
        expectedUpdatedAt: created.entry.updatedAt - 1,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'save',
        scope: { layer: 'global' },
        id: 'ro-entry',
        title: 'Try overwrite read-only',
        description: '',
        body: '',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  const updated = await service.handle(0, 11, {
    action: 'save',
    scope: { layer: 'global' },
    id: created.entry.id,
    title: 'Prefer minimal diffs',
    description: 'Tight scope only.',
    body: 'Touch only whitelisted files.',
    expectedUpdatedAt: created.entry.updatedAt,
  })
  assert.equal(updated.created, false)
  assert.equal(updated.entry.title, 'Prefer minimal diffs')

  rejectSecretOnSave = true
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'save',
        scope: { layer: 'global' },
        title: 'Secret test',
        description: '',
        body: 'token',
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'operation_restricted')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  rejectSecretOnSave = false

  // 6. Remove requires confirmation, blocks read-only & stale timestamp, then removes.
  await assert.rejects(
    () =>
      service.handle(0, 13, {
        action: 'remove',
        scope: { layer: 'global' },
        id: 'ro-entry',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'remove',
        scope: { layer: 'global' },
        id: updated.entry.id,
        confirmed: true,
        expectedUpdatedAt: updated.entry.updatedAt - 1,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const removed = await service.handle(0, 15, {
    action: 'remove',
    scope: { layer: 'global' },
    id: updated.entry.id,
    confirmed: true,
    expectedUpdatedAt: updated.entry.updatedAt,
  })
  assert.equal(removed.action, 'remove')
  assert.equal(removed.id, updated.entry.id)
  assert.equal(globalStore.has(updated.entry.id), false)

  // 7. Move to global requires confirmation, rejects read-only, moves entry from authorized project.
  await assert.rejects(
    () =>
      service.handle(0, 16, {
        action: 'moveToGlobal',
        project: AUTHORIZED_PROJECT,
        id: 'ro-proj',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  const moved = await service.handle(0, 17, {
    action: 'moveToGlobal',
    project: AUTHORIZED_PROJECT,
    id: 'build-steps',
    confirmed: true,
    expectedUpdatedAt: 1_700_000_060_000,
  })
  assert.equal(moved.action, 'moveToGlobal')
  assert.equal(moved.fromProject, AUTHORIZED_PROJECT)
  assert.equal(moved.fromId, 'build-steps')
  assert.equal(moved.entry.id, 'moved-build-steps')
  assert.ok(!JSON.stringify(moved).includes(SECRET))

  // 8. setEnabled with explicit confirmation only calls memory.setEnabled (no provider overwrite).
  const beforeToggle = calls.length
  const toggled = await service.handle(0, 18, {
    action: 'setEnabled',
    enabled: false,
    confirmed: true,
  })
  assert.equal(toggled.action, 'setEnabled')
  assert.equal(toggled.enabled, false)
  assert.equal(enabled, false)
  assert.deepEqual(calls.slice(beforeToggle), [['memory.setEnabled', { enabled: false }]])

  // 9. Host error never leaks secrets.
  failOverview = true
  await assert.rejects(
    () => service.handle(0, 19, { action: 'overview' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failOverview = false

  // 10. Push event `memory.changed` emits revisioned changed notice and stops after close.
  emitted.length = 0
  service.receive({ type: 'memory.changed' })
  service.receive({ type: 'projects.changed', projects: [] })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].id, 0)
  assert.equal(emitted[0].data.event, 'changed')
  assert.ok(emitted[0].data.revision > toggled.revision)

  await service.close()
  emitted.length = 0
  service.receive({ type: 'memory.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 20, { action: 'overview' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: memMod }, { module: rpcMod }, { module: protoMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-memory.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
  ])
  await verifyLiveMemory(memMod.MemoryService, rpcMod.PortRequestError, protoMod.PreviewError)
  console.log('Live memory checks passed.')
}
