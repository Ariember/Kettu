import assert from 'node:assert/strict'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

export async function verifyPluginUpdates(LiveSettings, LiveClient) {
  const profile = await mkdtemp(join(tmpdir(), 'gpui-plugin-review-'))
  const settings = new LiveSettings(profile, 'en')
  const canary = 'private-host-field-923'
  const pluginId = 'p0123456789ab'
  const mutations = []
  const server = {
    name: 'tasks',
    type: 'sse',
    change: 'added',
    runs: 'https://example.invalid/mcp?token=' + canary,
    digest: 'a'.repeat(64),
  }
  const held = {
    version: '2.0.0',
    revision: '9'.repeat(40),
    permissions: ['tools'],
    declared: ['tools'],
    foundAt: 1,
    script: true,
    servers: [server],
  }
  const fresh = () => ({
    id: pluginId,
    updatedAt: 2,
    installedAt: 1,
    source: { kind: 'github', url: 'https://github.invalid/' + canary },
    contents: { version: '1.0.0', native: false },
    revision: '1'.repeat(40),
    held: structuredClone(held),
    availableUpdate: null,
    values: { password: canary },
    previous: { version: '0.9.0', revision: '0'.repeat(40) },
  })
  let plugin = fresh()
  let checks = 0
  const port = {
    async request(method, params) {
      if (method === 'plugins.list') return { plugins: [plugin] }
      if (method === 'plugins.checkUpdates') {
        assert.deepEqual(params, { pluginId })
        checks++
        return { plugins: [plugin] }
      }
      if (['plugins.applyUpdate', 'plugins.declineUpdate', 'plugins.rollBack'].includes(method)) {
        assert.equal(params.pluginId, pluginId)
        assert.match(params.expectedUpdate, /^[0-9a-f]{64}$/)
        mutations.push(method)
        if (method === 'plugins.rollBack') plugin.revision = plugin.previous.revision
        if (method === 'plugins.applyUpdate')
          plugin.revision = (plugin.held ?? plugin.availableUpdate).revision
        plugin.held = null
        plugin.availableUpdate = null
        return plugin
      }
      assert.fail('Unexpected plugin operation')
    },
  }
  let token = 0
  try {
    await settings.load()
    const runtime = { profile, settings, agentsReady: async () => {} }
    for (const remote of [true, false]) {
      const frames = []
      const client = new LiveClient(port, (frame) => frames.push(frame), runtime, undefined, remote)
      const run = async (operation, fields = {}, id = 2) => {
        client.processLine(
          JSON.stringify({
            v: 1,
            id,
            op: 'service',
            service: 'settings',
            token: ++token,
            data: { action: 'pluginUpdate', operation, ...fields },
          }),
        )
        await client.drain()
        assert.equal(frames.length, 1)
        const response = frames.shift()
        assert(!JSON.stringify(response).includes(canary))
        assert(!JSON.stringify(response).includes(server.digest))
        return response
      }
      const prepare = async (mode = 'update') => (await run('prepare', { pluginId, mode })).data
      const confirm = ({ handle }) => ({ handle, confirmed: true })
      try {
        if (remote) {
          assert.equal((await run('check', { pluginId })).error, 'operation_restricted')
          assert.equal(checks, 0)
          continue
        }
        assert.equal((await run('check', { pluginId, force: true })).error, 'unexpected_field')
        assert.equal((await run('check', { pluginId: 'untrusted' })).error, 'invalid_request')
        assert.deepEqual((await run('check', { pluginId })).data, {
          checked: true,
          available: true,
          updated: false,
        })
        assert.equal(checks, 1)
        const first = await prepare()
        assert.equal(first.current, '1.0.0')
        assert.equal(first.next, '2.0.0')
        assert.equal(first.blocked, false)
        assert.equal(first.script, true)
        assert.deepEqual(first.servers, [
          { name: 'tasks', host: 'example.invalid', change: 'added' },
        ])
        assert.equal(first.permissions[0].permission, 'tools')
        assert.equal((await run('apply', confirm(first), 3)).error, 'operation_restricted')
        assert.equal((await run('cancel', { handle: first.handle })).data.cancelled, true)
        assert.equal((await run('apply', confirm(first))).error, 'operation_restricted')
        assert.equal(
          (await run('apply', { handle: (await prepare()).handle })).error,
          'operation_restricted',
        )
        const changed = await prepare()
        plugin.held.servers[0].digest = 'b'.repeat(64)
        assert.equal((await run('apply', confirm(changed))).error, 'conflict')
        assert.equal(
          (await run('decline', confirm(await prepare('rollback')))).error,
          'operation_restricted',
        )
        for (const changes of [
          { native: true },
          { permissions: ['not-a-permission'] },
          { servers: [{ ...server, type: 'stdio' }] },
          { servers: [{ ...server, runs: 'https://user:' + canary + '@example.invalid' }] },
          { servers: [{ ...server, digest: undefined }] },
        ]) {
          plugin.held = { ...held, ...changes }
          const stale = await prepare()
          assert(stale.blocked)
          assert.equal((await run('apply', confirm(stale))).error, 'operation_restricted')
        }
        assert.deepEqual(mutations, [])
        assert.equal((await run('decline', confirm(await prepare()))).data.completed, 'decline')
        plugin = fresh()
        const grant = confirm(await prepare())
        assert.equal((await run('apply', grant)).data.completed, 'update')
        assert.equal((await run('apply', grant)).error, 'operation_restricted')
        plugin = fresh()
        assert.equal(
          (await run('apply', confirm(await prepare('rollback')))).data.completed,
          'rollback',
        )
        assert.deepEqual(mutations, [
          'plugins.declineUpdate',
          'plugins.applyUpdate',
          'plugins.rollBack',
        ])
      } finally {
        await client.close()
      }
    }
    const { runnerImport } = await import('vite')
    const {
      module: { PluginUpdates },
    } = await runnerImport(join(import.meta.dirname, 'live-plugin-updates.ts'), {
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    plugin = fresh()
    let clock = 0
    const service = new PluginUpdates({ port, cloud: () => false }, () => clock)
    const grant = await service.handle(3, { operation: 'prepare', pluginId, mode: 'update' })
    clock += 5 * 60_000
    await assert.rejects(
      service.handle(3, { operation: 'apply', handle: grant.handle, confirmed: true }),
      { code: 'operation_restricted' },
    )
    plugin.source.kind = 'kettu'
    await assert.rejects(service.handle(3, { operation: 'check', pluginId }), {
      code: 'operation_restricted',
    })
    service.close()
    await assert.rejects(service.handle(3, { operation: 'prepare', pluginId, mode: 'update' }), {
      code: 'operation_restricted',
    })
    assert.equal(mutations.length, 3)
    assert.equal(checks, 1)
  } finally {
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}
