// Exercise the desktop settings and host event queue in a fresh profile.
// The verifier below is only a fixture for the inert regular file we create.
// No driver, user session, outside process or system permission is used.
import assert from 'node:assert/strict'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

async function fixtureComputer(settings, profile) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-desktop-preferences.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    plugins: [
      {
        name: 'inert-app-permission-fixture',
        enforce: 'pre',
        resolveId(id) {
          if (id === './package-cua-driver.mjs') return '\0inert-verifier'
        },
        load(id) {
          if (id === '\0inert-verifier')
            return (
              'export const verifyInstalledDriver = async path => path === ' +
              JSON.stringify(profile)
            )
        },
      },
    ],
    logLevel: 'silent',
  })
  const driverPath = join(profile, 'non-driver-fixture')
  const computer = new module.LocalComputer(settings, { driverPath })
  computer.bind({
    sessions: { computerRefusal: (id) => (id === 'fixture' ? null : 'unavailable') },
  })
  assert.equal(await computer.prepare(), false)
  return { computer, driverPath }
}

export async function verifyComputerApps(LiveSettings, LiveClient) {
  const profile = await mkdtemp(join(tmpdir(), 'gpui-application-list-'))
  const settings = new LiveSettings(profile, 'en')
  const app = { id: 'com.example.reader', name: 'Fixture Reader' }
  const denied = { id: 'com.example.editor', name: 'Fixture Editor' }
  let client, computer
  try {
    await settings.load()
    await settings.bind(async () => {})
    await settings.mutate((s) => ({ ...s, computerUse: { ...s.computerUse, enabled: true } }))
    const fixture = await fixtureComputer(settings, profile)
    computer = fixture.computer
    const push = async (target, revoke = false) => {
      const settled = Promise.withResolvers()
      const off = computer.listen((event) => settled.resolve(event))
      assert.equal(computer.handle({ type: 'host:computer-app-allow', app: target }), true)
      if (revoke) computer.invalidate()
      const result = await settled.promise
      off()
      return result.event
    }
    assert.equal(await push(app), 'computerAppError')
    assert.deepEqual(settings.snapshot().computerUse.allowedApps, [])
    await writeFile(fixture.driverPath, 'inert fixture', { mode: 0o700 })
    assert.equal(await computer.prepare(), true)
    assert.equal(computer.generation('other'), undefined)
    assert.equal(await push(denied, true), 'computerAppError')
    assert.deepEqual(settings.snapshot().computerUse.allowedApps, [])
    assert.equal(await push(app), 'computerAppsChanged')
    assert.equal(await push(app), 'computerAppsChanged')
    assert.deepEqual(settings.snapshot().computerUse.allowedApps, [app])
    const before = computer.generation('fixture')
    assert(Number.isInteger(before))

    const frames = []
    let sequence = 0
    client = new LiveClient(
      { request: () => assert.fail('Unexpected host operation') },
      (frame) => frames.push(frame),
      { settings, profile, computer, agentsReady: async () => {} },
    )
    const send = async (data) => {
      client.processLine(
        JSON.stringify({
          v: 1,
          op: 'service',
          service: 'settings',
          id: 2,
          token: ++sequence,
          data,
        }),
      )
      await client.drain()
      assert.equal(frames.length, 1)
      return frames.pop()
    }
    const list = async () => (await send({ action: 'desktopPermissions' })).data.allowedApps
    const forget = async (fields) => send({ action: 'forgetComputerApp', ...fields })
    assert.deepEqual(await list(), [app])
    assert.equal((await forget({ id: app.id, extra: true })).error, 'unexpected_field')
    assert.equal((await forget({ id: denied.id })).error, 'not_found')
    assert.deepEqual(await list(), [app])
    assert.deepEqual((await forget({ id: app.id })).data.allowedApps, [])
    assert.notEqual(computer.generation('fixture'), before)
    assert.equal((await forget({ id: app.id })).error, 'not_found')
    assert.deepEqual(await list(), [])
    const grant = {
      ...app,
      installRoot: '/opt/reader',
      publisher: 'studio',
      path: '/opt/reader/app',
    }
    assert.equal(await push(grant), 'computerAppsChanged')
    assert.deepEqual(settings.snapshot().computerUse.allowedApps, [grant])
    const other = { ...grant, installRoot: '/opt/other', path: '/opt/other/app' }
    assert.equal(await push(other), 'computerAppsChanged')
    const grants = await list()
    assert.deepEqual(
      grants.map(({ id, name }) => ({ id, name })),
      [app, app],
    )
    assert(!JSON.stringify(grants).includes('/opt/'))
    assert.notEqual(grants[0].item, grants[1].item)
    assert.equal((await forget({ id: app.id })).error, 'not_found')
    assert.equal((await forget({ id: app.id, item: grants[1].item })).data.allowedApps.length, 1)
    assert.deepEqual(settings.snapshot().computerUse.allowedApps, [grant])
    assert.equal((await forget({ id: app.id, item: grants[0].item })).error, 'operation_restricted')
    const block = { action: 'blockComputerApp', id: app.id.toUpperCase(), name: app.name }
    const unblock = { action: 'unblockComputerApp', id: app.id }
    assert.equal((await send({ ...block, id: '/opt/reader/app' })).error, 'invalid_request')
    assert.equal((await send({ ...block, allowedApps: [] })).error, 'unexpected_field')
    const blocked = (await send(block)).data
    assert.deepEqual(blocked.allowedApps, [])
    assert.deepEqual(blocked.blockedApps, [app])
    assert.equal((await send(block)).error, 'conflict')
    assert.equal(await push(grant), 'computerAppError')
    const reopened = new LiveSettings(profile, 'en')
    await reopened.load()
    assert.deepEqual(reopened.host().computerUse.blockedApps, [app])
    assert.deepEqual((await send(unblock)).data.blockedApps, [])
    assert.equal((await send(unblock)).error, 'not_found')
    assert.deepEqual(await list(), [])
    const restored = new LiveSettings(profile, 'en')
    await restored.load()
    assert.deepEqual(restored.host().computerUse.allowedApps, [])
  } finally {
    await client?.close()
    await computer?.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}
