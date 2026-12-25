import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { runnerImport } from 'vite'

export async function verifyProjectFolderChange(projMod, serviceMod, portRpcMod, settingsMod) {
  const { ProjectsService, ProjectDirectory, HostFolderChangeChannel } = projMod
  const {
    applyProjectMovesToSettings,
    forwardProjectMovesToRemotes,
    createFolderChangeHostCoordinator,
  } = serviceMod
  const { PortRequestError } = portRpcMod
  const { DEFAULT_SETTINGS } = settingsMod

  const baseDir = path.resolve(import.meta.dirname, 'workspace-a')
  const targetDir = path.resolve(import.meta.dirname, 'workspace-b')
  const lostDir = path.resolve(import.meta.dirname, 'lost-project')
  const extraDir = path.resolve(import.meta.dirname, 'shared-extra')

  const calls = []
  const emitted = []
  const channel = new HostFolderChangeChannel()
  const dir = new ProjectDirectory()
  const activeRow = {
    path: baseDir,
    name: 'Workspace A',
    missing: false,
    archivedAt: null,
    pinnedAt: null,
  }
  const [listed] = dir.catalog([{ ...activeRow }])

  let nextChangeResponse = null
  let nextCheckOpenResponse = { lost: null }
  let nextCheckFolderResponse = null
  let nextFolderChangeState = { current: null, last: null }
  let nextCancelResult = { cancelled: true }
  let unknownMethodMode = false

  const port = {
    async request(method, params) {
      calls.push([method, params])
      if (unknownMethodMode) {
        throw new PortRequestError({ code: 'unknown_method', message: 'Unknown method' })
      }
      switch (method) {
        case 'projects.list':
          return [{ ...activeRow }]
        case 'projects.groups':
          return []
        case 'projects.noProject':
          return { pinnedAt: null }
        case 'projects.checkOpen':
          return nextCheckOpenResponse
        case 'projects.add':
          return {
            path: params.path,
            name: path.basename(params.path),
            missing: false,
            archivedAt: null,
            pinnedAt: null,
          }
        case 'projects.checkFolder':
          return nextCheckFolderResponse
        case 'projects.changeFolder':
          if (typeof nextChangeResponse === 'function') return nextChangeResponse(params)
          return nextChangeResponse
        case 'projects.folderChange':
          return nextFolderChangeState
        case 'projects.cancelFolderChange':
          return nextCancelResult
        default:
          assert.fail(`Unexpected host method: ${method}`)
      }
    },
  }

  const service = new ProjectsService(
    {
      port,
      profile: path.resolve(import.meta.dirname, 'fake-profile'),
      projectDirectory: dir,
      projectBusy: () => false,
      projectForPin: (handle) => dir.forPin(handle),
      emit: (id, data) => emitted.push({ id, data }),
      locale: () => 'en',
      cloud: () => false,
    },
    { folderChangeChannel: channel },
  )

  // 1. checkOpen returns lost: null and rejects invalid paths/fields.
  const openNone = await service.handle(0, 1, { action: 'checkOpen', path: extraDir })
  assert.deepEqual(openNone, { action: 'checkOpen', lost: null })
  await assert.rejects(
    () => service.handle(0, 2, { action: 'checkOpen', path: 'relative/path' }),
    (err) => err?.code === 'invalid_request',
  )

  // 2. checkOpen with a lost project sanitizes offer and enables adoption by path.
  nextCheckOpenResponse = {
    lost: {
      path: lostDir,
      name: 'Lost Project',
      archived: true,
      others: ['Other Lost'],
      check: {
        to: extraDir,
        refusal: null,
        counts: {
          sessions: 4,
          archivedSessions: 1,
          routines: 2,
          bots: 1,
          scripts: 1,
          memories: 3,
          artifacts: 2,
          tasks: 1,
          autofix: 0,
          projectsInside: 0,
          worktrees: [{ sessionId: 's-1', path: path.resolve(extraDir, '.wt') }],
          agents: ['Claude Code', 'Pi'],
          agentsUnsure: ['Pi'],
        },
      },
    },
  }
  const openLost = await service.handle(0, 3, { action: 'checkOpen', path: extraDir })
  assert.equal(openLost.action, 'checkOpen')
  assert.equal(openLost.lost.path, lostDir)
  assert.equal(openLost.lost.archived, true)
  assert.deepEqual(openLost.lost.others, ['Other Lost'])
  assert.equal(openLost.lost.check.counts.sessions, 4)
  assert.deepEqual(openLost.lost.check.counts.agentsUnsure, ['Pi'])

  // 3. Adopting the lost project via changeFolder(path) succeeds; arbitrary paths fail.
  nextChangeResponse = {
    current: {
      id: 'move-adopt-1',
      path: lostDir,
      to: extraDir,
      phase: 'waiting',
      waitingFor: [{ kind: 'session', id: 's-1', title: 'Running turn' }],
    },
    last: null,
  }
  const adoptStarted = await service.handle(0, 4, {
    action: 'changeFolder',
    path: lostDir,
    to: extraDir,
  })
  assert.equal(adoptStarted.action, 'changeFolder')
  assert.equal(adoptStarted.change.current.phase, 'waiting')
  assert.equal(adoptStarted.change.current.waitingFor.length, 1)
  assert.equal(adoptStarted.renewing, false)

  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'changeFolder',
        path: path.resolve(import.meta.dirname, 'unapproved'),
        to: targetDir,
      }),
    (err) => err?.code === 'project_unavailable',
  )

  // 4. addProject supports asNew: true and rejects non-boolean asNew.
  const addedAsNew = await service.handle(0, 6, {
    action: 'addProject',
    path: extraDir,
    asNew: true,
  })
  assert.equal(addedAsNew.action, 'addProject')
  assert.equal(addedAsNew.project.path, extraDir)
  const addCall = calls.findLast(([m]) => m === 'projects.add')
  assert.deepEqual(addCall[1], { path: extraDir, asNew: true })

  await assert.rejects(
    () => service.handle(0, 7, { action: 'addProject', path: extraDir, asNew: 'yes' }),
    (err) => err?.code === 'invalid_request',
  )

  // 5. checkFolder validates handle and preserves refusal details (space / project / etc.).
  nextCheckFolderResponse = {
    to: targetDir,
    refusal: { reason: 'space', missing: 10485760 },
    counts: null,
  }
  const checkSpace = await service.handle(0, 8, {
    action: 'checkFolder',
    handle: listed.handle,
    to: targetDir,
  })
  assert.deepEqual(checkSpace, {
    action: 'checkFolder',
    path: baseDir,
    to: targetDir,
    refusal: { reason: 'space', missing: 10485760 },
    counts: null,
  })

  // 6. changeFolder preserves conflict refusal details cleanly instead of throwing bare conflict.
  nextChangeResponse = () => {
    throw new PortRequestError({
      code: 'conflict',
      message: 'Folder refused',
      data: { refusal: { reason: 'project', name: 'Existing App' } },
    })
  }
  const changeRefused = await service.handle(0, 9, {
    action: 'changeFolder',
    handle: listed.handle,
    to: targetDir,
  })
  assert.equal(changeRefused.action, 'changeFolder')
  assert.equal(changeRefused.refused, true)
  assert.deepEqual(changeRefused.refusal, { reason: 'project', name: 'Existing App' })
  assert.equal(changeRefused.change, null)

  // 7. folderChange & cancelFolderChange return state and include host channel status.
  channel.setSlowStart(true)
  assert.deepEqual(emitted.at(-1), {
    id: 0,
    data: { event: 'folderChangeStatus', renewing: false, slowStart: true, stuck: null },
  })
  nextFolderChangeState = {
    current: {
      id: 'move-2',
      path: baseDir,
      to: targetDir,
      phase: 'waiting',
      waitingFor: [{ kind: 'terminal', id: 'term-1', title: 'npm run dev' }],
    },
    last: null,
  }
  const stateReply = await service.handle(0, 10, { action: 'folderChange' })
  assert.equal(stateReply.action, 'folderChange')
  assert.equal(stateReply.change.current.id, 'move-2')
  assert.equal(stateReply.slowStart, true)

  const cancelled = await service.handle(0, 11, { action: 'cancelFolderChange' })
  assert.deepEqual(cancelled, { action: 'cancelFolderChange', cancelled: true })
  nextCancelResult = { cancelled: false }
  const notCancelled = await service.handle(0, 12, { action: 'cancelFolderChange' })
  assert.deepEqual(notCancelled, { action: 'cancelFolderChange', cancelled: false })

  // 8. projects.folderChangeChanged push event forwards cleanly with current channel status.
  channel.setReady()
  const beforeLen = emitted.length
  service.receive({
    type: 'projects.folderChangeChanged',
    change: {
      current: null,
      last: { id: 'move-2', path: baseDir, to: targetDir, ok: true },
    },
  })
  assert.equal(emitted.length, beforeLen + 1)
  assert.deepEqual(emitted.at(-1), {
    id: 0,
    data: {
      event: 'folderChangeChanged',
      change: {
        current: null,
        last: { id: 'move-2', path: baseDir, to: targetDir, ok: true },
      },
      renewing: false,
      slowStart: false,
      stuck: null,
    },
  })

  // 9. Older host unknown_method degrades gracefully for checkOpen / checkFolder / folderChange.
  unknownMethodMode = true
  const legacyOpen = await service.handle(0, 13, { action: 'checkOpen', path: extraDir })
  assert.deepEqual(legacyOpen, { action: 'checkOpen', lost: null, unsupported: true })
  const legacyState = await service.handle(0, 14, { action: 'folderChange' })
  assert.equal(legacyState.unsupported, true)
  assert.deepEqual(legacyState.change, { current: null, last: null })
  unknownMethodMode = false

  await service.close()

  // 10. live-service coordinator: pre-onCreated host:slow-start, host:stuck, host:project-moves,
  //     and host:renewing are never dropped before settings are bound.
  const coordChannel = new HostFolderChangeChannel()
  const appliedBatches = []
  const coord = createFolderChangeHostCoordinator({
    channel: coordChannel,
    applyMoves: async (moves) => {
      appliedBatches.push(moves)
    },
    isClosing: () => false,
  })
  const sampleMove = { id: 'mv-1', from: baseDir, to: targetDir, at: 1700000000000 }
  assert.equal(coord.handleEarly({ type: 'host:slow-start' }), true)
  assert.equal(coordChannel.status().slowStart, true)
  assert.equal(coord.handleEarly({ type: 'host:project-moves', moves: [sampleMove] }), true)
  // Buffered until settings.bind completes.
  assert.equal(appliedBatches.length, 0)
  await coord.onSettingsBound()
  assert.equal(appliedBatches.length, 1)
  assert.deepEqual(appliedBatches[0], [sampleMove])

  assert.equal(
    coord.handleEarly({ type: 'host:stuck', message: 'Disk full during journal replay' }),
    true,
  )
  assert.equal(coordChannel.status().stuck, 'Disk full during journal replay')
  assert.equal(coordChannel.status().slowStart, false)

  assert.equal(coord.handleEarly({ type: 'host:renewing' }), true)
  assert.equal(coordChannel.status().renewing, true)
  assert.equal(coordChannel.status().stuck, null)
  assert.equal(coord.takePendingRenewal(), true)
  assert.equal(coord.takePendingRenewal(), false)

  // 11. applyProjectMovesToSettings supports both direct followMoves() and mutate() fallback.
  const directCalls = []
  await applyProjectMovesToSettings(
    {
      mutate: async () => assert.fail('Should prefer followMoves when available'),
      followMoves: (moves, plat) => {
        directCalls.push([moves, plat])
      },
    },
    [sampleMove],
    'win32',
  )
  assert.equal(directCalls.length, 1)
  assert.deepEqual(directCalls[0], [[sampleMove], 'win32'])

  let storedSettings = structuredClone(DEFAULT_SETTINGS)
  storedSettings.marketplace.mcp = [
    {
      id: 'manual:1',
      name: 'demo',
      on: true,
      spec: { type: 'stdio', command: 'node', args: [] },
      projects: { mode: 'only', paths: [baseDir] },
    },
  ]
  const fallbackTarget = {
    mutate: async (fn) => {
      storedSettings = await fn(structuredClone(storedSettings))
    },
  }
  await applyProjectMovesToSettings(fallbackTarget, [sampleMove], process.platform)
  assert.deepEqual(storedSettings.projectMoves, ['mv-1'])
  assert.deepEqual(storedSettings.marketplace.mcp[0].projects.paths, [targetDir])
  // Idempotent on replay.
  await applyProjectMovesToSettings(fallbackTarget, [sampleMove], process.platform)
  assert.deepEqual(storedSettings.projectMoves, ['mv-1'])

  // 12. forwardProjectMovesToRemotes notifies online paired hosts and skips offline / errors.
  const remoteCalls = []
  const fakeRemoteHub = {
    knownHosts: () => [
      { id: 'host-online', connection: { state: 'online' } },
      { id: 'host-offline', connection: { state: 'offline' } },
      { id: 'host-err', connection: { state: 'online' } },
    ],
    port: (hostId) => ({
      async request(method, params) {
        remoteCalls.push([hostId, method, params])
        if (hostId === 'host-err') throw new Error('old remote')
      },
    }),
  }
  await forwardProjectMovesToRemotes(fakeRemoteHub, [sampleMove])
  assert.deepEqual(remoteCalls, [
    ['host-online', 'projects.followMoves', { moves: [sampleMove] }],
    ['host-err', 'projects.followMoves', { moves: [sampleMove] }],
  ])
}

if (import.meta.main) {
  const opts = {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [proj, rpc, settings] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-projects.ts'), opts),
    runnerImport(path.join(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, '../../../src/shared/settings.ts'), opts),
  ])
  await verifyProjectFolderChange(proj.module, proj.module, rpc.module, settings.module)
  console.log('Project folder change checks passed.')
}
