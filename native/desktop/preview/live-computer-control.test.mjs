// Focused regression tests for live-computer-control.ts:
// - Full ComputerHold event projection (control: 'agent'|'you', agentName, app, window, hosts, no appPath leak)
// - Active & non-active (background) sessionId routing without mis-controlling the active row
// - Incoming remote-caller hold routing via controlLocalHold and stale/mismatched sessionId conflict guards
// - computer.stop / takeOver / handBack / show / remoteControl RPC dispatch and error classification
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

async function verify({ ComputerControlService, projectComputerHoldEvent }, PortRequestError) {
  const activeSessionId = 'sess-active-0'
  const bgSessionId = 'sess-background-2'
  const calls = []
  const localHoldCalls = []
  let stoppedLocal = 0

  // 1. projectComputerHoldEvent maps full ComputerHold (including control: 'you') and strips appPath.
  const projectedAgent = projectComputerHoldEvent({
    sessionId: bgSessionId,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    app: 'Finder',
    appPath: '/System/Library/CoreServices/Finder.app',
    window: { pid: 101, id: 7, title: 'Desktop' },
    control: 'agent',
    act: null,
  })
  assert.deepEqual(projectedAgent, {
    event: 'computerHold',
    held: true,
    sessionId: bgSessionId,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    app: 'Finder',
    windowTitle: 'Desktop',
    hasWindow: true,
    control: 'agent',
    paused: false,
    sourceHostName: null,
    sourceSessionId: null,
    targetHostName: null,
  })
  assert(!JSON.stringify(projectedAgent).includes('/System/Library'))

  const projectedYou = projectComputerHoldEvent({
    sessionId: bgSessionId,
    agentId: 'codex',
    agentName: 'Codex',
    sourceHostName: 'Office Mac',
    sourceSessionId: 'remote-sess-9',
    app: 'Notes',
    appPath: '/Applications/Notes.app',
    window: null,
    control: 'you',
    act: null,
  })
  assert.equal(projectedYou.paused, true)
  assert.equal(projectedYou.control, 'you')
  assert.equal(projectedYou.hasWindow, false)
  assert.equal(projectedYou.sourceHostName, 'Office Mac')
  assert.equal(projectedYou.sourceSessionId, 'remote-sess-9')

  const projectedEmpty = projectComputerHoldEvent(null)
  assert.equal(projectedEmpty.held, false)
  assert.equal(projectedEmpty.sessionId, null)
  assert.equal(projectedEmpty.paused, false)

  let currentHold = {
    sessionId: activeSessionId,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    app: 'Safari',
    appPath: '/Applications/Safari.app',
    window: { pid: 42, id: 9, title: 'Docs' },
    control: 'agent',
    act: null,
  }

  const ctx = {
    session: (id) => {
      if (id === 0) return activeSessionId
      if (id === 2) return bgSessionId
      throw new Error('unknown row')
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'computer.remoteControl') {
          if (params.action === 'release' || params.action === 'stop') {
            return { hold: null }
          }
          return {
            hold: {
              app: 'Finder',
              appPath: null,
              action: 'act',
              control: params.action === 'take-over' ? 'you' : 'agent',
              window: null,
              act: null,
            },
          }
        }
        return undefined
      },
    },
  }

  const localSvc = new ComputerControlService(ctx, {
    platform: 'win32',
    remoteWorkspace: false,
    getHold: () => currentHold,
    onStopLocal: () => {
      stoppedLocal++
    },
    controlLocalHold: (sid, action) => {
      localHoldCalls.push([sid, action])
    },
  })

  // 2. Status reflects full ComputerHold snapshot (including control -> paused and hasWindow).
  const status = await localSvc.handle(0, 1, { action: 'status' })
  assert.deepEqual(status, {
    ok: true,
    held: true,
    matchesSession: true,
    sessionId: activeSessionId,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    app: 'Safari',
    windowTitle: 'Docs',
    hasWindow: true,
    control: 'agent',
    paused: false,
    sourceHostName: null,
    sourceSessionId: null,
    targetHostName: null,
    platform: 'win32',
    supportsLocalShow: true,
    remoteWorkspace: false,
  })

  // 3. takeOver, handBack, show, stop dispatch exact host RPCs with state receipts.
  assert.deepEqual(
    await localSvc.handle(0, 2, { action: 'takeOver', sessionId: activeSessionId }),
    {
      ok: true,
      action: 'takeOver',
      sessionId: activeSessionId,
      hold: { app: 'Safari', paused: true },
    },
  )
  assert.deepEqual(calls.at(-1), ['computer.takeOver', { sessionId: activeSessionId }])

  assert.deepEqual(
    await localSvc.handle(0, 3, { action: 'handBack', sessionId: activeSessionId }),
    {
      ok: true,
      action: 'handBack',
      sessionId: activeSessionId,
      hold: { app: 'Safari', paused: false },
    },
  )
  assert.deepEqual(calls.at(-1), ['computer.handBack', { sessionId: activeSessionId }])

  assert.deepEqual(await localSvc.handle(0, 4, { action: 'show', sessionId: activeSessionId }), {
    ok: true,
    action: 'show',
    sessionId: activeSessionId,
  })
  assert.deepEqual(calls.at(-1), ['computer.show', { sessionId: activeSessionId }])

  assert.deepEqual(await localSvc.handle(0, 5, { action: 'stop', sessionId: activeSessionId }), {
    ok: true,
    action: 'stop',
    sessionId: activeSessionId,
    hold: null,
  })
  assert.deepEqual(calls.at(-1), ['computer.stop', { sessionId: activeSessionId }])
  assert.equal(stoppedLocal, 1)

  // 4. Background (non-active) session hold: viewing row 0 must NEVER mis-control sess-active-0!
  currentHold = {
    sessionId: bgSessionId,
    agentId: 'codex',
    agentName: 'Codex',
    app: 'VS Code',
    appPath: null,
    window: { pid: 88, id: 12, title: 'main.rs' },
    control: 'you',
    act: null,
  }
  const bgStatusFromActiveRow = await localSvc.handle(0, 6, { action: 'status' })
  assert.equal(bgStatusFromActiveRow.held, true)
  assert.equal(bgStatusFromActiveRow.matchesSession, false)
  assert.equal(bgStatusFromActiveRow.sessionId, bgSessionId)
  assert.equal(bgStatusFromActiveRow.paused, true)

  // Unscoped request on active row 0 rejects with conflict instead of touching activeSessionId!
  await assert.rejects(() => localSvc.handle(0, 7, { action: 'handBack' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  // Stale explicit sessionId also rejects with conflict!
  await assert.rejects(
    () => localSvc.handle(0, 8, { action: 'handBack', sessionId: activeSessionId }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // Explicit holding sessionId from row 0 targets bgSessionId accurately!
  assert.deepEqual(await localSvc.handle(0, 9, { action: 'handBack', sessionId: bgSessionId }), {
    ok: true,
    action: 'handBack',
    sessionId: bgSessionId,
    hold: { app: 'VS Code', paused: false },
  })
  assert.deepEqual(calls.at(-1), ['computer.handBack', { sessionId: bgSessionId }])

  // 5. Incoming remote paired agent hold routes via controlLocalHold (not local writable session RPC).
  const remoteCallerSession = 'remote-host-1:sess-42'
  currentHold = {
    sessionId: remoteCallerSession,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    sourceHostName: 'Studio Mac',
    sourceSessionId: 'sess-42',
    app: 'Calendar',
    appPath: null,
    window: { pid: 55, id: 3, title: 'Calendar' },
    control: 'agent',
    act: null,
  }
  const callsBeforeRemoteHold = calls.length
  await localSvc.handle(0, 10, { action: 'takeOver', sessionId: remoteCallerSession })
  await localSvc.handle(0, 11, { action: 'handBack', sessionId: remoteCallerSession })
  await localSvc.handle(0, 12, { action: 'stop', sessionId: remoteCallerSession })
  assert.equal(calls.length, callsBeforeRemoteHold)
  assert.deepEqual(localHoldCalls, [
    [remoteCallerSession, 'take-over'],
    [remoteCallerSession, 'hand-back'],
    [remoteCallerSession, 'stop'],
  ])

  // 6. When no hold is active, explicit sessionId fails closed with not_found.
  currentHold = null
  await assert.rejects(() => localSvc.handle(0, 13, { action: 'stop', sessionId: bgSessionId }), {
    name: 'PreviewError',
    code: 'not_found',
  })

  // 7. remoteControl targets explicit background sessionId and blocks local show when targetHostName is set.
  currentHold = {
    sessionId: bgSessionId,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    targetHostName: 'Lab Linux',
    app: 'Firefox',
    appPath: null,
    window: null,
    control: 'agent',
    act: null,
  }
  await assert.rejects(() => localSvc.handle(0, 14, { action: 'show', sessionId: bgSessionId }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  const rc = await localSvc.handle(0, 15, {
    action: 'remoteControl',
    remoteAction: 'take-over',
    sessionId: bgSessionId,
  })
  assert.deepEqual(rc, {
    ok: true,
    action: 'remoteControl',
    sessionId: bgSessionId,
    hold: { app: 'Finder', paused: true },
  })
  assert.deepEqual(calls.at(-1), [
    'computer.remoteControl',
    { sourceSessionId: bgSessionId, action: 'take-over' },
  ])
  const rcHandBack = await localSvc.handle(0, 16, {
    action: 'remoteControl',
    remoteAction: 'hand-back',
    sessionId: bgSessionId,
  })
  assert.deepEqual(rcHandBack, {
    ok: true,
    action: 'remoteControl',
    sessionId: bgSessionId,
    hold: { app: 'Finder', paused: false },
  })
  const rcRelease = await localSvc.handle(0, 17, {
    action: 'remoteControl',
    remoteAction: 'release',
    sessionId: bgSessionId,
  })
  assert.deepEqual(rcRelease, {
    ok: true,
    action: 'remoteControl',
    sessionId: bgSessionId,
    hold: null,
  })

  // 8. Rejects unexpected fields, unknown actions, invalid sessionId, and invalid remoteAction.
  await assert.rejects(() => localSvc.handle(0, 18, { action: 'stop', extra: 1 }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })
  await assert.rejects(() => localSvc.handle(0, 19, { action: 'unknown' }), {
    name: 'PreviewError',
    code: 'unsupported_op',
  })
  await assert.rejects(() => localSvc.handle(0, 20, { action: 'stop', sessionId: 'bad\nid' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () => localSvc.handle(0, 21, { action: 'remoteControl', remoteAction: 'reboot' }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // 9. Remote workspace explicitly blocks computer.show while allowing takeOver/handBack/stop.
  currentHold = {
    sessionId: activeSessionId,
    agentId: 'claude-code',
    agentName: 'Claude Code',
    app: 'Safari',
    appPath: null,
    window: { pid: 1, id: 2, title: 'Safari' },
    control: 'agent',
    act: null,
  }
  const remoteSvc = new ComputerControlService(ctx, {
    platform: 'darwin',
    remoteWorkspace: true,
    getHold: () => currentHold,
  })
  const rStatus = await remoteSvc.handle(0, 22, { action: 'status' })
  assert.equal(rStatus.supportsLocalShow, false)
  assert.equal(rStatus.remoteWorkspace, true)
  await assert.rejects(
    () => remoteSvc.handle(0, 23, { action: 'show', sessionId: activeSessionId }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.deepEqual(
    await remoteSvc.handle(0, 24, { action: 'takeOver', sessionId: activeSessionId }),
    {
      ok: true,
      action: 'takeOver',
      sessionId: activeSessionId,
      hold: { app: 'Safari', paused: true },
    },
  )

  // 10. Maps PortRequestError codes safely and rejects after close().
  const failSvc = new ComputerControlService({
    session: () => activeSessionId,
    port: {
      async request() {
        throw new PortRequestError({ code: 'restricted', message: 'OS permission denied' })
      },
    },
  })
  await assert.rejects(() => failSvc.handle(0, 25, { action: 'show' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await failSvc.close()
  await assert.rejects(() => failSvc.handle(0, 26, { action: 'stop' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  await localSvc.close()
  await remoteSvc.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: mod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-computer-control.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verify(mod, rpcMod.PortRequestError)
  console.log('Live computer control checks passed.')
}
