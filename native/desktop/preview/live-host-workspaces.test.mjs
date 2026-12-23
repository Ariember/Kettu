import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { runnerImport } from 'vite'

const options = {
  configFile: false,
  envDir: false,
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

const {
  module: { WorkspacesService, isWorkspaceAction, WORKSPACE_ACTIONS },
} = await runnerImport(path.join(import.meta.dirname, 'live-host-workspaces.ts'), options)
const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)
const {
  module: { MAX_HOST_WORKSPACES, THIS_COMPUTER_HOST_ID },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/host-workspaces.ts'),
  options,
)
const {
  module: { PreviewError },
} = await runnerImport(path.join(import.meta.dirname, 'protocol.ts'), options)

function createMockSettings(initial = []) {
  const canary = 'secret-unprojected-settings-canary'
  let current = structuredClone(DEFAULT_SETTINGS)
  current.hostWorkspaces = structuredClone(initial)
  current.general.scratchRoot = `/private/${canary}`
  let queue = Promise.resolve()
  let failNextMutate = null
  let failNextRead = null
  let writeCount = 0

  const port = {
    async readTrustedSnapshot() {
      await queue
      if (failNextRead) {
        const err = failNextRead
        failNextRead = null
        throw err
      }
      return structuredClone(current)
    },
    async mutate(transform) {
      const run = queue.then(async () => {
        await Promise.resolve()
        if (failNextMutate) {
          const err = failNextMutate
          failNextMutate = null
          throw err
        }
        const next = await transform(structuredClone(current))
        if (next !== current) {
          current = next
          writeCount += 1
        }
      })
      queue = run.catch(() => {})
      return run
    },
  }

  return {
    port,
    canary,
    get current() {
      return current
    },
    get writeCount() {
      return writeCount
    },
    failNextMutate(err) {
      failNextMutate = err
    },
    failNextRead(err) {
      failNextRead = err
    },
  }
}

// 1. Action guard accepts every workspace action and rejects unrelated values.
for (const action of WORKSPACE_ACTIONS) {
  assert.equal(isWorkspaceAction(action), true)
}
for (const bad of [null, undefined, 42, '', 'patch', 'get', 'hostWorkspaceUnknown', {}]) {
  assert.equal(isWorkspaceAction(bad), false)
}

// 2. Initial read sanitizes stored data and never leaks unrelated settings fields.
{
  const mock = createMockSettings([
    {
      id: 'company',
      name: '  Company\nOffice  ',
      hostIds: [THIS_COMPUTER_HOST_ID, 'corp-1', 'corp-1'],
    },
    { id: 'bad id!', name: 'Dropped', hostIds: ['x'] },
  ])
  const service = new WorkspacesService(mock.port)
  const snap = await service.handle({ action: 'hostWorkspaces' })
  assert.equal(snap.revision, 1)
  assert.deepEqual(snap.workspaces, [
    { id: 'company', name: 'Company Office', hostIds: [THIS_COMPUTER_HOST_ID, 'corp-1'] },
  ])
  assert.equal(JSON.stringify(snap).includes(mock.canary), false)

  await assert.rejects(service.handle({ action: 'hostWorkspaces', extra: true }), {
    code: 'unexpected_field',
  })
  await assert.rejects(service.handle('not-an-object'), { code: 'invalid_request' })
}

// 3. Create, rename, toggle member, set members, reorder, and confirmed delete lifecycle.
{
  const mock = createMockSettings([])
  const service = new WorkspacesService(mock.port)

  const initial = await service.handle({ action: 'hostWorkspaces' })
  assert.equal(initial.revision, 1)
  assert.deepEqual(initial.workspaces, [])

  // Rejects blank name, empty hosts, control chars, unknown fields.
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceCreate',
      name: '   ',
      hostIds: [THIS_COMPUTER_HOST_ID],
    }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle({ action: 'hostWorkspaceCreate', name: 'Empty', hostIds: [] }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceCreate',
      name: 'BadHost',
      hostIds: ['bad\nhost'],
    }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceCreate',
      name: 'Extra',
      hostIds: [THIS_COMPUTER_HOST_ID],
      extra: 1,
    }),
    { code: 'unexpected_field' },
  )

  // Create two workspaces; names normalize and hostIds deduplicate in order.
  const created1 = await service.handle({
    action: 'hostWorkspaceCreate',
    name: '  Company\tTeam  ',
    hostIds: [THIS_COMPUTER_HOST_ID, 'corp-1', 'corp-1'],
  })
  assert.ok(created1.addedId)
  assert.equal(created1.revision, 2)
  assert.deepEqual(created1.workspaces, [
    { id: created1.addedId, name: 'Company Team', hostIds: [THIS_COMPUTER_HOST_ID, 'corp-1'] },
  ])

  const created2 = await service.handle({
    action: 'hostWorkspaceCreate',
    name: 'Home',
    hostIds: ['home-nas'],
  })
  assert.ok(created2.addedId)
  assert.equal(created2.revision, 3)
  assert.equal(created2.workspaces.length, 2)

  // Rename workspace.
  const renamed = await service.handle({
    action: 'hostWorkspaceRename',
    id: created1.addedId,
    name: '  Work HQ  ',
  })
  assert.equal(renamed.revision, 4)
  assert.equal(renamed.workspaces[0].name, 'Work HQ')

  await assert.rejects(
    service.handle({ action: 'hostWorkspaceRename', id: created1.addedId, name: '  \t ' }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle({ action: 'hostWorkspaceRename', id: 'missing-id', name: 'Valid' }),
    { code: 'not_found' },
  )

  // Toggle members: add and remove; refuse removing last remaining host.
  const addedMember = await service.handle({
    action: 'hostWorkspaceToggleMember',
    id: created1.addedId,
    hostId: 'corp-2',
    included: true,
  })
  assert.deepEqual(addedMember.workspaces[0].hostIds, [THIS_COMPUTER_HOST_ID, 'corp-1', 'corp-2'])

  const removedMember = await service.handle({
    action: 'hostWorkspaceToggleMember',
    id: created1.addedId,
    hostId: 'corp-1',
    included: false,
  })
  assert.deepEqual(removedMember.workspaces[0].hostIds, [THIS_COMPUTER_HOST_ID, 'corp-2'])

  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceToggleMember',
      id: created2.addedId,
      hostId: 'home-nas',
      included: false,
    }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceToggleMember',
      id: created2.addedId,
      hostId: 'home-nas',
      included: 'yes',
    }),
    { code: 'invalid_request' },
  )

  // Set/reorder members within a workspace.
  const reorderedMembers = await service.handle({
    action: 'hostWorkspaceSetMembers',
    id: created1.addedId,
    hostIds: ['corp-2', THIS_COMPUTER_HOST_ID, 'corp-2'],
  })
  assert.deepEqual(reorderedMembers.workspaces[0].hostIds, ['corp-2', THIS_COMPUTER_HOST_ID])

  await assert.rejects(
    service.handle({ action: 'hostWorkspaceSetMembers', id: created1.addedId, hostIds: [] }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceSetMembers',
      id: 'does-not-exist',
      hostIds: [THIS_COMPUTER_HOST_ID],
    }),
    { code: 'not_found' },
  )

  // Reorder saved workspaces.
  const reordered = await service.handle({
    action: 'hostWorkspaceReorder',
    ids: [created2.addedId, created1.addedId],
  })
  assert.deepEqual(
    reordered.workspaces.map((ws) => ws.id),
    [created2.addedId, created1.addedId],
  )

  // Reorder rejects duplicates and stale/partial permutations.
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceReorder',
      ids: [created1.addedId, created1.addedId],
    }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle({ action: 'hostWorkspaceReorder', ids: [created1.addedId] }),
    { code: 'conflict' },
  )
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceReorder',
      ids: [created1.addedId, 'unknown-ws'],
    }),
    { code: 'conflict' },
  )

  // Delete requires explicit confirmation and checks expectedRevision.
  await assert.rejects(
    service.handle({ action: 'hostWorkspaceDelete', id: created2.addedId, confirmed: false }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceDelete',
      id: created2.addedId,
      confirmed: true,
      expectedRevision: reordered.revision - 1,
    }),
    { code: 'conflict' },
  )

  const deleted = await service.handle({
    action: 'hostWorkspaceDelete',
    id: created2.addedId,
    confirmed: true,
    expectedRevision: reordered.revision,
  })
  assert.equal(deleted.removedId, created2.addedId)
  assert.deepEqual(
    deleted.workspaces.map((ws) => ws.id),
    [created1.addedId],
  )

  await assert.rejects(
    service.handle({ action: 'hostWorkspaceDelete', id: created2.addedId, confirmed: true }),
    { code: 'not_found' },
  )
}

// 4. Enforces MAX_HOST_WORKSPACES limit.
{
  const full = Array.from({ length: MAX_HOST_WORKSPACES }, (_, idx) => ({
    id: `ws-${idx}`,
    name: `Workspace ${idx}`,
    hostIds: [THIS_COMPUTER_HOST_ID],
  }))
  const mock = createMockSettings(full)
  const service = new WorkspacesService(mock.port)
  await assert.rejects(
    service.handle({
      action: 'hostWorkspaceCreate',
      name: 'Overflow',
      hostIds: [THIS_COMPUTER_HOST_ID],
    }),
    { code: 'operation_restricted' },
  )
}

// 5. Concurrent overlapping mutations serialize cleanly and recover after an error without leaking secrets.
{
  const mock = createMockSettings([{ id: 'ws-a', name: 'Alpha', hostIds: [THIS_COMPUTER_HOST_ID] }])
  const service = new WorkspacesService(mock.port)

  await Promise.all([
    service.handle({
      action: 'hostWorkspaceToggleMember',
      id: 'ws-a',
      hostId: 'host-1',
      included: true,
    }),
    service.handle({
      action: 'hostWorkspaceToggleMember',
      id: 'ws-a',
      hostId: 'host-2',
      included: true,
    }),
    service.handle({
      action: 'hostWorkspaceRename',
      id: 'ws-a',
      name: 'Alpha Updated',
    }),
  ])

  const after = await service.handle({ action: 'hostWorkspaces' })
  assert.deepEqual(after.workspaces, [
    {
      id: 'ws-a',
      name: 'Alpha Updated',
      hostIds: [THIS_COMPUTER_HOST_ID, 'host-1', 'host-2'],
    },
  ])

  mock.failNextMutate(new Error(`disk failure at /secret/${mock.canary}`))
  await assert.rejects(
    service.handle({ action: 'hostWorkspaceRename', id: 'ws-a', name: 'Should Fail' }),
    (err) =>
      err?.name === 'PreviewError' &&
      err.code === 'request_failed' &&
      !String(err.message).includes(mock.canary),
  )

  mock.failNextRead(new PreviewError('operation_restricted'))
  await assert.rejects(service.handle({ action: 'hostWorkspaces' }), {
    code: 'operation_restricted',
  })

  // Subsequent mutations continue working cleanly.
  const recovered = await service.handle({
    action: 'hostWorkspaceRename',
    id: 'ws-a',
    name: 'Recovered',
  })
  assert.equal(recovered.workspaces[0].name, 'Recovered')
}

console.log('Live host workspaces service checks passed.')
