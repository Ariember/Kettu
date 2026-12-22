import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { link, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

export async function verifyFleetUpdates({ FleetUpdates }) {
  const secret = 'private-token-canary'
  const calls = []
  let generation = 1
  let status = {
    current: '1.0.0',
    readOnly: false,
    mode: 'install',
    state: { kind: 'available', version: '2.0.0', mode: 'install' },
    requestId: secret,
    initiator: { deviceId: secret },
  }
  let agent = {
    id: 'codex',
    isDefault: true,
    name: secret,
    harnessId: 'codex',
    harnessName: secret,
    version: '1.0.0',
    update: { adapterVersion: '2.0.0' },
    release: { version: '1.0.0', registry: true },
    state: 'ready',
    account: { name: secret },
  }
  let blocked = false
  let beforeList
  let checkGate
  let pending
  const hub = {
    updatesPort() {
      return {
        generation,
        status: async () => {
          if (blocked) throw Error(secret)
          return status
        },
        check: async () => {
          calls.push('check')
          if (checkGate) await checkGate.promise
          return status
        },
        download: async () => {
          calls.push('download')
          return (status = {
            ...status,
            state: { kind: 'downloading', version: '2.0.0', percent: 43.2 },
          })
        },
        restart: async () => {
          calls.push('restart')
          return { ...status, phase: 'restarting' }
        },
        cancel: async () => {
          calls.push('cancel')
          return (status = { ...status, state: { kind: 'idle', checkedAt: 100 } })
        },
        confirm: async (id, action) => {
          assert.equal(id, secret)
          calls.push(action)
          return (status = {
            ...status,
            confirmation: null,
            state: { kind: 'ready', version: '2.0.0' },
          })
        },
      }
    },
    port() {
      return {
        request: async (method, params) => {
          if (method === 'agents.list' || method === 'agents.checkUpdates') {
            if (beforeList) beforeList()
            if (method === 'agents.checkUpdates') calls.push(method)
            return [agent]
          }
          calls.push(method)
          assert.deepEqual(params, { agentId: 'codex' })
          if (method === 'agents.update') {
            if (pending) {
              agent.task = { kind: 'update', state: 'running' }
              await pending.promise
              return
            }
            agent.release.version = agent.update.adapterVersion
            agent.update = null
          } else if (method === 'agents.cancelTask') {
            agent.task = null
            pending.resolve()
          } else if (method === 'agents.skipUpdate') {
            agent.updateSkipped = true
          } else assert.fail(method)
        },
      }
    },
  }
  const fleet = new FleetUpdates(hub, (id) => id === 'host')
  const run = (operation, extra = {}) =>
    fleet.handle('host', { action: 'fleetUpdates', operation, hostId: 'host', ...extra })
  const confirmation = (view, index) => ({
    generation: view.generation,
    revision: view.revision,
    confirmed: true,
    ...(index === undefined ? {} : { index }),
  })
  await assert.rejects(() => fleet.handle('other', { operation: 'status' }), {
    code: 'operation_restricted',
  })
  await assert.rejects(() => run('status', { method: 'updates.restart' }), {
    code: 'unexpected_field',
  })
  await assert.rejects(() => run('updates.restart'), { code: 'invalid_request' })
  const first = await run('status')
  assert(!JSON.stringify(first).includes(secret))
  assert.equal(first.harnesses[0].canUpdate, true)
  assert.equal(first.harnesses[0].fingerprint, undefined)
  await assert.rejects(() => run('download', { ...confirmation(first), confirmed: false }), {
    code: 'operation_restricted',
  })
  await assert.rejects(() => run('restart', confirmation(first)), { code: 'operation_restricted' })
  generation++
  await assert.rejects(() => run('download', confirmation(first)), { code: 'operation_restricted' })
  const second = await run('status')
  status.state.version = '3.0.0'
  await assert.rejects(() => run('download', confirmation(second)), { code: 'conflict' })
  status.state.version = '2.0.0'
  agent.update.adapterVersion = '3.0.0'
  await assert.rejects(() => run('harnessUpdate', confirmation(second, 0)), { code: 'conflict' })
  assert.deepEqual(calls, [])
  const downloading = await run('download', confirmation(second))
  assert.equal(downloading.app.progress, 43)
  assert.equal((await run('cancel', confirmation(downloading))).app.phase, 'idle')
  assert.deepEqual(calls, ['download', 'cancel'])
  status = {
    ...status,
    state: { kind: 'ready', version: '2.0.0' },
    phase: 'awaiting_confirmation',
    confirmation: {
      requestId: secret,
      choices: ['cancel', 'whenIdle'],
      busy: { sessions: 1, terminals: 2, terminalDetails: [{ title: secret }], unsavedFiles: 0 },
    },
  }
  const waiting = await run('status')
  assert(!JSON.stringify(waiting).includes(secret))
  await assert.rejects(() => run('now', confirmation(waiting)), { code: 'operation_restricted' })
  await run('whenIdle', confirmation(waiting))
  assert.equal(calls.at(-1), 'whenIdle')
  status = { ...status, state: { kind: 'off', reason: 'unsupported' }, phase: 'off' }
  const off = await run('check')
  assert.equal(off.app.canDownload, false)
  assert.equal(calls.at(-1), 'agents.checkUpdates')
  assert(!calls.includes('check'))
  blocked = true
  const partial = await run('status')
  assert.equal(partial.app, null)
  assert.equal(partial.harnesses[0].target, '3.0.0')
  blocked = false
  beforeList = () => {
    generation++
    beforeList = undefined
  }
  await assert.rejects(() => run('harnessUpdate', confirmation(partial, 0)), {
    code: 'session_closed',
  })
  const current = await run('status')
  pending = Promise.withResolvers()
  const work = run('harnessUpdate', confirmation(current, 0))
  await new Promise((resolve) => setImmediate(resolve))
  await assert.rejects(() => run('harnessCancel', confirmation(current, 2)), {
    code: 'operation_restricted',
  })
  const cancelled = await run('harnessCancel', confirmation(current, 0))
  await assert.rejects(work, { code: 'operation_restricted' })
  assert.equal(cancelled.harnesses[0].busy, false)
  assert.equal(calls.at(-1), 'agents.cancelTask')
  pending = undefined
  const updated = await run('harnessUpdate', confirmation(cancelled, 0))
  assert.equal(updated.harnesses.length, 0)
  status = { ...status, state: { kind: 'idle', checkedAt: null }, phase: 'idle' }
  const beforeHarnessCheck = calls.length
  const onlyHarnesses = await run('checkHarnesses')
  assert.equal(onlyHarnesses.app.canCheck, true)
  assert.deepEqual(calls.slice(beforeHarnessCheck), ['agents.checkUpdates'])
  await assert.rejects(() => run('checkHarnesses', { index: 1 }), { code: 'unexpected_field' })
  checkGate = Promise.withResolvers()
  const closing = run('check')
  fleet.close()
  checkGate.resolve()
  await assert.rejects(closing, { code: 'session_closed' })
  await assert.rejects(() => run('status'), { code: 'operation_restricted' })
}

async function verifyAutoUpdate({ SshDaemonUpdates }) {
  const folder = await mkdtemp(join(tmpdir(), 'gpui-daemon-update-'))
  const id = 'a'.repeat(32)
  const key = new Uint8Array(32).fill(3)
  const deviceId = createHash('sha256').update(key).digest('hex').slice(0, 32)
  const initiator = { kind: 'remote', deviceId }
  const confirmation = {
    requestId: 'this-attempt',
    version: '2.0.0',
    initiator,
    choices: ['whenIdle', 'now', 'cancel'],
    busy: {
      sessions: 1,
      waitableSessions: 1,
      terminals: 0,
      backgroundTerminals: 0,
      unsavedFiles: 0,
    },
  }
  async function scenario(run, version = '2.0.0') {
    const dir = await mkdtemp(join(folder, 'case-'))
    const state = {
      enabled: true,
      blocked: false,
      channel: 'stable',
      generation: 1,
      host: {
        id,
        publicKey: 'paired',
        ssh: { target: 'test.invalid', sshPort: 22 },
        connection: { state: 'online' },
        version: '1.0.0',
      },
      info: {
        version: '1.0.0',
        updates: true,
        remoteUpdateFlow: true,
        isPackaged: true,
        remoteSwitch: false,
      },
      status: {
        current: '1.0.0',
        state: { kind: 'available', version: '2.0.0', mode: 'install' },
        phase: 'available',
        mode: 'install',
        readOnly: false,
        channel: 'stable',
        restartWhenIdle: null,
      },
      response: {
        phase: 'awaiting_confirmation',
        requestId: 'this-attempt',
        initiator,
        confirmation,
      },
      work: { terminals: [], sessions: [] },
      agents: [],
      calls: [],
      waits: 0,
      read: 0,
    }
    const admin = {
      generation: state.generation,
      info: async () => {
        state.read++
        await state.infoHook?.()
        return state.info
      },
      runningWork: async () => state.work,
      paired: async (id) => id === deviceId && state.revoked !== true,
      status: async () => {
        await state.statusHook?.()
        return state.status
      },
      download: async () => {
        state.calls.push('download')
        if (state.denied) throw new Error('private-canary')
        if (state.afterDownload) await state.afterDownload()
        return { ...state.status, ...state.response }
      },
      restart: async () => {
        state.calls.push('restart')
        return { ...state.status, ...state.response }
      },
      confirm: async (requestId, action) => {
        state.calls.push([requestId, action])
        state.confirmed?.resolve()
        return state.status
      },
    }
    const client = {
      options: { key: { publicKey: key }, client: { version } },
      statusOf: (requested) => (requested === id ? state.host : null),
      manageSsh: async (id, entry) => {
        state.calls.push([id, entry])
        return { ok: true }
      },
    }
    const hub = {
      client: () => client,
      settingsGeneration: () => state.generation,
      updatesPort: () => admin,
      port: () => ({
        request: async (method) => {
          assert.equal(method, 'agents.list')
          return state.agents
        },
      }),
    }
    let subscriber
    const preferences = {
      snapshot: () => ({
        remote: { autoUpdateSshDaemons: state.enabled },
        updates: { channel: state.channel },
      }),
      onSshAutoUpdateChange(listener) {
        subscriber = listener
        return () => {
          subscriber = undefined
        }
      },
    }
    state.set = (enabled) => {
      state.enabled = enabled
      subscriber?.(enabled)
    }
    state.create = () =>
      new SshDaemonUpdates(
        hub,
        dir,
        preferences,
        version,
        () => state.blocked,
        async () => {
          assert.ok(++state.waits < 5, 'unbounded retry')
          await state.tick?.()
        },
      )
    state.file = join(dir, 'ssh-update-attempts.json')
    const service = state.create()
    try {
      await run(state, service, () => service.sync([id]))
    } finally {
      service.close()
      assert.equal(subscriber, undefined)
      assert.ok(!state.calls.flat().includes('now'))
    }
  }
  try {
    for (const version of ['0.0.0', 'unstable', '1.0.0', '2.0.0-beta.3']) {
      await scenario(async (state, service, sync) => {
        await sync()
        assert.equal(state.read, 0)
      }, version)
    }
    await scenario(async (state, service, sync) => {
      state.enabled = false
      await sync()
      state.enabled = true
      state.blocked = true
      await sync()
      state.blocked = false
      state.host.connection.state = 'offline'
      await sync()
      state.host.connection.state = 'online'
      state.host.ssh = null
      await sync()
      assert.equal(state.read, 0)
      assert.deepEqual(state.calls, [])
    })
    await scenario(async (state, service, sync) => {
      state.channel = 'beta'
      await sync()
      state.channel = 'stable'
      state.info.remoteSwitch = true
      await sync()
      state.info.remoteSwitch = false
      state.status.readOnly = true
      await sync()
      state.status.readOnly = false
      state.status.restartWhenIdle = { sessions: 1 }
      await sync()
      assert.deepEqual(state.calls, [])
    })
    for (const changed of [
      (state) => {
        state.generation++
      },
      (state) => {
        state.host.ssh.target = 'changed.invalid'
      },
      (state) => {
        state.host.publicKey = 'another'
      },
      (state) => {
        state.blocked = true
      },
      (state) => state.set(false),
      (_, service) => service.close(),
    ]) {
      await scenario(async (state, service, sync) => {
        state.infoHook = () => changed(state, service)
        await sync()
        assert.deepEqual(state.calls, [])
      })
    }
    await scenario(async (state, service, sync) => {
      await Promise.all([sync(), sync()])
      await sync()
      assert.deepEqual(state.calls, ['download', ['this-attempt', 'whenIdle']])
      assert.deepEqual(JSON.parse(await readFile(state.file, 'utf8')), { [id]: '2.0.0' })
      service.close()
      const resumed = state.create()
      try {
        await resumed.sync([id])
        assert.equal(state.calls.length, 2)
        state.set(false)
        state.confirmed = Promise.withResolvers()
        state.set(true)
        await state.confirmed.promise
        assert.deepEqual(state.calls.slice(2), ['download', ['this-attempt', 'whenIdle']])
      } finally {
        resumed.close()
      }
    })
    for (const patch of [
      { requestId: 'stale-request' },
      { initiator: { kind: 'remote', deviceId: 'other-device' } },
      { confirmation: { ...confirmation, choices: ['now', 'cancel'] } },
      { confirmation: { ...confirmation, busy: { ...confirmation.busy, unsavedFiles: 1 } } },
      { confirmation: { ...confirmation, busy: { ...confirmation.busy, backgroundTerminals: 1 } } },
      {
        confirmation: {
          ...confirmation,
          busy: { ...confirmation.busy, terminalDetails: [{ background: true }] },
        },
      },
    ]) {
      await scenario(async (state, service, sync) => {
        Object.assign(state.response, patch)
        await sync()
        assert.deepEqual(state.calls, ['download'])
      })
    }
    await scenario(async (state, service, sync) => {
      state.afterDownload = async () => {
        state.generation++
      }
      await sync()
      assert.deepEqual(state.calls, ['download'])
    })
    await scenario(async (state, service, sync) => {
      state.denied = true
      await sync()
      await sync()
      assert.deepEqual(state.calls, ['download'])
      assert.equal(service.state(id), 'failed')
    })
    await scenario(async (state, service, sync) => {
      state.agents = [{ task: { kind: 'update', state: 'running' } }]
      state.tick = () => {
        state.agents = []
      }
      state.status.state = { kind: 'ready', version: '2.0.0' }
      state.status.phase = 'ready'
      await sync()
      assert.deepEqual(state.calls, ['restart', ['this-attempt', 'whenIdle']])
      assert.equal(state.waits, 1)
    })
    await scenario(async (state, service, sync) => {
      state.info.updates = false
      state.work.sessions = [{ turn: true }]
      state.tick = () => {
        state.work.sessions = []
      }
      await sync()
      assert.equal(state.waits, 2)
      assert.deepEqual(state.calls, [[id, { kind: 'update' }]])
    })
    await scenario(async (state, service, sync) => {
      state.info.updates = false
      state.tick = () => {
        state.revoked = true
      }
      await sync()
      assert.equal(service.state(id), 'failed')
      assert.deepEqual(state.calls, [])
    })
    for (const work of [
      null,
      { sessions: [] },
      { sessions: [], terminals: [{ background: true }] },
    ]) {
      await scenario(async (state, service, sync) => {
        state.info.updates = false
        state.work = work
        await sync()
        assert.deepEqual(state.calls, [])
        assert.equal(service.state(id), 'failed')
      })
    }
    await scenario(async (state, service, sync) => {
      state.info.updates = false
      state.tick = () => state.set(false)
      await sync()
      assert.deepEqual(state.calls, [])
      assert.equal(service.state(id), undefined)
    })
    await scenario(async (state, service, sync) => {
      await writeFile(state.file, '{invalid')
      await sync()
      await writeFile(state.file, '{}')
      await link(state.file, state.file + '.link')
      await sync()
      assert.equal(service.state(id), 'failed')
      assert.deepEqual(state.calls, [])
      assert.equal(await readFile(state.file, 'utf8'), '{}')
    })
  } finally {
    await rm(folder, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-fleet-updates.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyFleetUpdates(module)
  const automatic = await runnerImport(join(import.meta.dirname, 'live-ssh-daemons.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyAutoUpdate(automatic.module)
  console.log('Fleet update checks passed.')
}
