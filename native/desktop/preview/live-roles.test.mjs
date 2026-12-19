// Run alone with `node native/desktop/preview/live-roles.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET = 'secret-role-canary-9182'
const HOST_ROLES_DIR = '/Users/private/Library/Application Support/Kettu/marketplace/roles'
const PLUGIN_FILE =
  '/Users/private/Library/Application Support/Kettu/marketplace/plugins/review/roles/security.md'

function makeHostRole(overrides = {}) {
  const slug = overrides.slug ?? 'code-reviewer'
  const origin = overrides.origin ?? { kind: 'user' }
  return {
    ref: overrides.ref ?? slug,
    slug,
    title: overrides.title ?? 'Code Reviewer',
    description: overrides.description ?? 'Strict review',
    suggests: overrides.suggests ?? { agent: 'codex', model: 'gpt-5', effort: 'high' },
    needs: overrides.needs ?? { skills: ['review-kit'], mcp: ['github'] },
    body: overrides.body ?? 'Inspect correctness and security boundaries first.',
    origin,
    file: overrides.file ?? `${HOST_ROLES_DIR}/${slug}.md`,
    secretHostMeta: { token: SECRET },
    ...overrides,
  }
}

export async function verifyLiveRoles(RolesService, PortRequestError) {
  const calls = []
  let failList = false
  let failReadBackOnce = false
  let malformedMode = null

  const userStore = new Map()
  userStore.set('code-reviewer', makeHostRole())
  const pluginRoles = [
    makeHostRole({
      ref: 'sec:security-auditor',
      slug: 'security-auditor',
      title: 'Security Auditor',
      description: 'Checks auth and sandboxes',
      suggests: { agent: 'claude-code' },
      needs: { skills: ['threat-model'], mcp: ['sast'] },
      body: 'Audit privilege boundaries carefully.',
      origin: {
        kind: 'plugin',
        id: 'plugin.sec',
        name: 'sec',
        title: 'Security Pack',
      },
      file: PLUGIN_FILE,
    }),
  ]

  const allRoles = () => [
    ...[...userStore.values()].map((r) => structuredClone(r)),
    ...pluginRoles.map((r) => structuredClone(r)),
  ]

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, structuredClone(params)])
        switch (method) {
          case 'roles.listEditable':
            if (failList) throw new Error(`disk read failed: ${SECRET}`)
            if (failReadBackOnce) {
              failReadBackOnce = false
              throw new PortRequestError({ code: 'busy', message: `busy ${SECRET}` })
            }
            if (malformedMode === 'envelope') return { roles: 'not-an-array' }
            if (malformedMode === 'item') return { roles: [{ slug: '../escape', ref: 'x' }] }
            return {
              roles: allRoles(),
              rolesDir: HOST_ROLES_DIR,
              internalSecret: SECRET,
            }

          case 'roles.save': {
            if (params.previousSlug && params.previousSlug !== params.slug) {
              if (!userStore.has(params.previousSlug)) {
                throw new PortRequestError({ code: 'not_found', message: 'missing' })
              }
              userStore.delete(params.previousSlug)
            }
            const saved = makeHostRole({
              ref: params.slug,
              slug: params.slug,
              title: params.title,
              description: params.description ?? '',
              suggests: params.suggests ?? {},
              needs: params.needs ?? { skills: [], mcp: [] },
              body: params.body,
              origin: { kind: 'user' },
              file: `${HOST_ROLES_DIR}/${params.slug}.md`,
            })
            userStore.set(params.slug, saved)
            return { role: structuredClone(saved) }
          }

          case 'roles.delete': {
            if (!userStore.has(params.slug)) {
              throw new PortRequestError({ code: 'not_found', message: 'missing' })
            }
            userStore.delete(params.slug)
            return
          }

          default:
            throw new Error(`unexpected host method: ${method}`)
        }
      },
    },
    emit() {},
    locale: () => 'en',
    cloud: () => false,
    profile: 'test-profile',
  }

  const service = new RolesService(ctx)
  const profile = await mkdtemp(path.join(tmpdir(), 'kettu-role-view-'))
  try {
    const rolesDir = path.join(profile, 'marketplace', 'roles')
    const revealed = []
    const viewer = new RolesService(
      {
        ...ctx,
        profile,
        port: {
          async request() {
            return { rolesDir, roles: allRoles() }
          },
        },
      },
      async (target, directory) => {
        revealed.push([target, directory])
        return true
      },
    )
    const show = (data) => viewer.handle(0, 1, { action: 'show', ...data })
    await assert.rejects(show({ slug: '../escape' }), { code: 'invalid_request' })
    await assert.rejects(show({ path: PLUGIN_FILE }), { code: 'unexpected_field' })
    await assert.rejects(show({ slug: 'security-auditor' }), { code: 'not_found' })
    assert.deepEqual(await show({}), { shown: true })
    const file = path.join(rolesDir, 'code-reviewer.md')
    await writeFile(file, 'test')
    assert.deepEqual(await show({ slug: 'code-reviewer' }), { shown: true })
    assert.deepEqual(revealed, [
      [await realpath(rolesDir), true],
      [await realpath(file), false],
    ])
  } finally {
    await rm(profile, { recursive: true, force: true })
  }
  const assertNoLeak = (value) => {
    const serialized = JSON.stringify(value)
    assert.equal(serialized.includes(SECRET), false, 'secret leaked into wire payload')
    assert.equal(serialized.includes(HOST_ROLES_DIR), false, 'host rolesDir leaked')
    assert.equal(serialized.includes(PLUGIN_FILE), false, 'host plugin file path leaked')
  }

  // 1. Real list projects user & plugin roles without host file paths or unknown fields.
  const listed = await service.handle(0, 1, { action: 'list' })
  assertNoLeak(listed)
  assert.equal(listed.roles.length, 2)
  assert.equal(listed.roles[0].slug, 'code-reviewer')
  assert.equal(listed.roles[0].editable, true)
  assert.deepEqual(listed.roles[0].needs, { skills: ['review-kit'], mcp: ['github'] })
  assert.equal('file' in listed.roles[0], false)
  assert.equal('rolesDir' in listed, false)
  assert.equal(listed.roles[1].origin.kind, 'plugin')
  assert.equal(listed.roles[1].origin.pluginTitle, 'Security Pack')
  assert.equal(listed.roles[1].editable, false)

  // 2. Host failures and malformed envelopes must surface errors (never fake empty list).
  failList = true
  await assert.rejects(
    () => service.handle(0, 2, { action: 'list' }),
    (err) => {
      assert.equal(String(err).includes(SECRET), false)
      return true
    },
  )
  failList = false

  malformedMode = 'envelope'
  await assert.rejects(() => service.handle(0, 3, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedMode = 'item'
  await assert.rejects(() => service.handle(0, 4, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedMode = null

  // 3. Reject arbitrary file paths, unknown fields, invalid slugs, empty fields, oversized body.
  for (const [payload, code] of [
    [{ action: 'list', rolesDir: '/etc' }, 'unexpected_field'],
    [
      {
        action: 'save',
        mode: 'create',
        slug: 'ok-slug',
        title: 'Title',
        body: 'Body',
        file: '/etc/passwd',
      },
      'unexpected_field',
    ],
    [
      {
        action: 'save',
        mode: 'create',
        slug: '../escape',
        title: 'Title',
        body: 'Body',
      },
      'invalid_request',
    ],
    [
      {
        action: 'save',
        mode: 'create',
        slug: 'a/b',
        title: 'Title',
        body: 'Body',
      },
      'invalid_request',
    ],
    [
      {
        action: 'save',
        mode: 'create',
        slug: 'ok-slug',
        previousSlug: 'code-reviewer',
        title: 'Title',
        body: 'Body',
      },
      'invalid_request',
    ],
    [
      {
        action: 'save',
        mode: 'create',
        slug: 'ok-slug',
        title: '   ',
        body: 'Body',
      },
      'empty_text',
    ],
    [
      {
        action: 'save',
        mode: 'create',
        slug: 'ok-slug',
        title: 'Title',
        body: '   ',
      },
      'empty_text',
    ],
    [
      {
        action: 'save',
        mode: 'create',
        slug: 'ok-slug',
        title: 'Title',
        body: 'x'.repeat(33 * 1024),
      },
      'text_too_long',
    ],
  ]) {
    await assert.rejects(() => service.handle(0, 5, payload), { name: 'PreviewError', code })
  }

  // 4. Create rejects duplicate user slug with conflict; valid create saves and reads back.
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'save',
        mode: 'create',
        slug: 'code-reviewer',
        title: 'Duplicate',
        body: 'Should not overwrite existing user role.',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  const created = await service.handle(0, 7, {
    action: 'save',
    mode: 'create',
    slug: 'architect',
    title: 'Architecture Reviewer',
    description: 'System boundaries and trade-offs',
    suggests: { agent: 'claude-code', effort: 'high' },
    needs: { skills: ['adr', 'adr'], mcp: ['linear'] },
    body: 'Focus on module boundaries and failure modes.',
  })
  assertNoLeak(created)
  assert.equal(created.refreshed, true)
  assert.equal(created.role.slug, 'architect')
  assert.deepEqual(created.role.needs, { skills: ['adr'], mcp: ['linear'] })
  assert.equal(created.roles.length, 3)

  // 5. Partial edit preserves existing role dependencies (`needs`) when omitted, and supports rename.
  const edited = await service.handle(0, 8, {
    action: 'save',
    mode: 'edit',
    previousSlug: 'code-reviewer',
    slug: 'senior-reviewer',
    title: 'Senior Code Reviewer',
    description: 'Updated description',
    body: 'Check concurrency, state, and security first.',
  })
  assertNoLeak(edited)
  assert.equal(edited.refreshed, true)
  assert.equal(edited.role.slug, 'senior-reviewer')
  assert.deepEqual(edited.role.needs, { skills: ['review-kit'], mcp: ['github'] })
  assert.equal(
    edited.roles.some((r) => r.slug === 'code-reviewer'),
    false,
  )
  assert.equal(
    edited.roles.some((r) => r.slug === 'senior-reviewer'),
    true,
  )

  // 6. Edit rejects rename conflict, plugin role edit, and missing role edit.
  await assert.rejects(
    () =>
      service.handle(0, 9, {
        action: 'save',
        mode: 'edit',
        previousSlug: 'senior-reviewer',
        slug: 'architect',
        title: 'Collision',
        body: 'Cannot rename onto existing user slug.',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'save',
        mode: 'edit',
        previousSlug: 'security-auditor',
        slug: 'security-auditor',
        title: 'Plugin Override',
        body: 'Cannot edit plugin role.',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 11, {
        action: 'save',
        mode: 'edit',
        previousSlug: 'missing-role',
        slug: 'missing-role',
        title: 'Ghost',
        body: 'Not present.',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 7. Read-back failure after save is surfaced explicitly (`refreshed: false`).
  let listCount = 0
  const origRequest = ctx.port.request.bind(ctx.port)
  ctx.port.request = async (method, params) => {
    if (method === 'roles.listEditable') {
      listCount += 1
      if (listCount === 2) failReadBackOnce = true
    }
    return origRequest(method, params)
  }
  const savedWithoutRefresh = await service.handle(0, 12, {
    action: 'save',
    mode: 'edit',
    previousSlug: 'architect',
    slug: 'architect',
    title: 'Architecture Reviewer v2',
    needs: { skills: ['adr'], mcp: ['linear', 'github'] },
    body: 'Focus on boundaries.',
  })
  ctx.port.request = origRequest
  assert.equal(savedWithoutRefresh.refreshed, false)
  assert.equal(savedWithoutRefresh.refreshError, 'session_busy')
  assert.deepEqual(savedWithoutRefresh.role.needs, { skills: ['adr'], mcp: ['linear', 'github'] })

  // 8. Delete requires explicit confirmation, blocks plugin roles, rejects missing, and reads back.
  await assert.rejects(
    () => service.handle(0, 13, { action: 'delete', slug: 'architect', confirmed: false }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () => service.handle(0, 14, { action: 'delete', slug: 'security-auditor', confirmed: true }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () => service.handle(0, 15, { action: 'delete', slug: 'nonexistent', confirmed: true }),
    { name: 'PreviewError', code: 'not_found' },
  )
  const deleted = await service.handle(0, 16, {
    action: 'delete',
    slug: 'architect',
    confirmed: true,
  })
  assertNoLeak(deleted)
  assert.equal(deleted.refreshed, true)
  assert.equal(deleted.deletedSlug, 'architect')
  assert.equal(
    deleted.roles.some((r) => r.slug === 'architect'),
    false,
  )

  // 9. Verify only allowlisted host methods were ever invoked.
  const methods = new Set(calls.map(([m]) => m))
  assert.deepEqual(methods, new Set(['roles.listEditable', 'roles.save', 'roles.delete']))

  // 10. Closed service refuses further calls.
  await service.close()
  await assert.rejects(() => service.handle(0, 17, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { mkdtemp, rm, writeFile } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const { runnerImport } = await import('vite')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-roles-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { RolesService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-roles.ts'))}\n` +
        `export { PortRequestError } from '@shared/port-rpc'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveRoles(module.RolesService, module.PortRequestError)
    console.log('Live roles checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
