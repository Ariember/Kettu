// Run alone with `node native/desktop/preview/live-agent-dispatch.test.mjs`.
// Verifies that LiveServices isolates only settings agentInstall/agentUpdate
// into a shared serial lane while keeping agentsOverview, agentCancelTask, and
// all other settings requests on the main settings lane and unified drain/close.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

async function flushTurns(turns = 4) {
  for (let i = 0; i < turns; i += 1) await setImmediate()
}

async function waitUntil(predicate, message, maxTurns = 50) {
  for (let i = 0; i < maxTurns; i += 1) {
    if (predicate()) return
    await setImmediate()
  }
  assert.fail(message)
}

export async function verifyLiveAgentDispatch(LiveServices) {
  const frames = []
  const started = []
  const finished = []
  const createCalls = []
  let closeCalls = 0

  const installGate = Promise.withResolvers()
  const updateGate = Promise.withResolvers()
  const mainWriteGate = Promise.withResolvers()
  const filesGate = Promise.withResolvers()

  let installRunning = false
  let updateRunning = false
  let activeAgentTasks = 0
  let maxAgentTaskConcurrency = 0

  const mockSettingsService = {
    async handle(_id, token, data) {
      const action =
        data && typeof data === 'object' && Object.prototype.hasOwnProperty.call(data, 'action')
          ? data.action
          : 'non-own'
      started.push(`${token}:${String(action)}`)

      if (action === 'agentInstall') {
        installRunning = true
        activeAgentTasks += 1
        maxAgentTaskConcurrency = Math.max(maxAgentTaskConcurrency, activeAgentTasks)
        try {
          await installGate.promise
        } finally {
          activeAgentTasks -= 1
          installRunning = false
          finished.push(`${token}:${action}`)
        }
        return { action, ok: true }
      }

      if (action === 'agentUpdate') {
        updateRunning = true
        activeAgentTasks += 1
        maxAgentTaskConcurrency = Math.max(maxAgentTaskConcurrency, activeAgentTasks)
        try {
          await updateGate.promise
        } finally {
          activeAgentTasks -= 1
          updateRunning = false
          finished.push(`${token}:${action}`)
        }
        return { action, ok: true }
      }

      if (action === 'save') {
        await mainWriteGate.promise
      }

      finished.push(`${token}:${String(action)}`)
      return { action, ok: true }
    },
    async close() {
      closeCalls += 1
    },
  }

  const mockFilesService = {
    async handle(_id, token, data) {
      const action = data && typeof data === 'object' ? data.action : 'unknown'
      started.push(`files:${token}:${String(action)}`)
      if (token === 40) await filesGate.promise
      finished.push(`files:${token}:${String(action)}`)
      return { ok: true }
    },
  }

  const bindings = {
    port: {
      async request(method) {
        throw new Error(`mock test must not call real host method: ${method}`)
      },
    },
    sessionDirectory: { get: () => undefined, list: () => [] },
    projectForPin: () => undefined,
    restoredProject: async () => undefined,
    listed: () => false,
    activeOptions: () => undefined,
    draftOptions: () => undefined,
    project: () => '',
    session: () => '',
  }

  const services = new LiveServices(bindings, (frame) => frames.push(frame))
  services.create = (service) => {
    createCalls.push(service)
    if (service === 'settings') return mockSettingsService
    if (service === 'files') return mockFilesService
    throw new Error(`unexpected service creation: ${service}`)
  }

  const send = (token, data, service = 'settings') =>
    services.process({ v: 1, op: 'service', id: 0, service, token, data })
  const frameOf = (token) => frames.find((f) => f.op === 'service' && f.token === token)

  // 1. Dispatch delayed agentInstall + agentUpdate + agentsOverview + agentCancelTask before any
  //    settings instance exists: only one SettingsService instance is created and shared.
  send(10, { action: 'agentInstall', agentId: 'codex' })
  send(11, { action: 'agentUpdate', agentId: 'claude-code' })
  send(12, { action: 'agentsOverview' })
  send(13, { action: 'agentCancelTask', agentId: 'codex' })

  await waitUntil(
    () => installRunning && frameOf(12) !== undefined && frameOf(13) !== undefined,
    'agentsOverview and agentCancelTask must reach host while agentInstall is delayed',
  )
  await flushTurns()

  assert.deepEqual(
    createCalls,
    ['settings'],
    'both settings lanes must share one SettingsService instance',
  )
  assert.equal(frameOf(10), undefined, 'agentInstall should still be pending')
  assert.equal(frameOf(12)?.data?.action, 'agentsOverview')
  assert.equal(frameOf(13)?.data?.action, 'agentCancelTask')
  assert.equal(updateRunning, false, 'agentUpdate must not preempt in-flight agentInstall')
  assert.equal(frameOf(11), undefined, 'agentUpdate must wait behind agentInstall')
  assert.equal(started.includes('11:agentUpdate'), false)

  // 2. Other settings writes and non-own prototype actions stay serialized on the main settings lane.
  send(20, { action: 'save' })
  send(21, { action: 'agentSkipUpdate', agentId: 'claude-code' })
  const protoBypass = Object.assign(Object.create({ action: 'agentInstall' }), { agentId: 'codex' })
  send(22, protoBypass)
  send(23, { action: 'agentsOverview' })
  await flushTurns()

  assert.equal(started.includes('20:save'), true)
  assert.equal(
    started.includes('21:agentSkipUpdate'),
    false,
    'other writes must not leave main lane',
  )
  assert.equal(started.includes('22:non-own'), false, 'prototype action must not hijack agent lane')
  assert.equal(started.includes('23:agentsOverview'), false, 'main lane must remain FIFO')

  mainWriteGate.resolve()
  await waitUntil(() => frameOf(23) !== undefined, 'main settings lane should drain in FIFO order')
  assert.deepEqual(finished.slice(-4), [
    '20:save',
    '21:agentSkipUpdate',
    '22:non-own',
    '23:agentsOverview',
  ])

  // 3. Non-settings services never use the agent-task lane even if payload has action:'agentInstall'.
  send(40, { action: 'list' }, 'files')
  send(41, { action: 'agentInstall' }, 'files')
  await flushTurns()
  assert.equal(started.includes('files:40:list'), true)
  assert.equal(started.includes('files:41:agentInstall'), false)
  filesGate.resolve()
  await waitUntil(() => frameOf(41) !== undefined, 'files lane should drain in order')

  // 4. Release agentInstall -> queued agentUpdate runs next with strict concurrency === 1.
  installGate.resolve()
  await waitUntil(
    () => frameOf(10) !== undefined && updateRunning,
    'agentUpdate must start only after agentInstall finishes',
  )
  assert.equal(frameOf(10)?.data?.ok, true)
  assert.equal(maxAgentTaskConcurrency, 1)

  // 5. Unified drain() and close() wait for the separate agent-task lane before completing.
  let drained = false
  const drainPromise = services.drain().then(() => {
    drained = true
  })
  let closed = false
  const closePromise = services.close().then(() => {
    closed = true
  })
  await flushTurns()
  assert.equal(drained, false, 'drain() must wait for pending agentUpdate')
  assert.equal(closed, false, 'close() must wait for pending agentUpdate')
  assert.equal(closeCalls, 0)

  updateGate.resolve()
  await Promise.all([drainPromise, closePromise])
  assert.equal(drained, true)
  assert.equal(closed, true)
  assert.equal(closeCalls, 1)
  assert.equal(maxAgentTaskConcurrency, 1)
  assert.ok(finished.indexOf('10:agentInstall') < started.indexOf('11:agentUpdate'))
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: servicesMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-services.ts'),
    opts,
  )
  await verifyLiveAgentDispatch(servicesMod.LiveServices)
  console.log('Live agent dispatch checks passed.')
}
