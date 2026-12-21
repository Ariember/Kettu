// Run alone with `node native/desktop/preview/live-turnundo.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import path from 'node:path'

const SECRET = 'sk-turnundo-canary-998877665544'
const ABS_ROOT_A = 'C:\\Users\\Alice\\PrivateRepo\\alpha'
const ABS_ROOT_B = 'C:\\Users\\Alice\\PrivateRepo\\beta'
const OUTSIDE_FILE = 'C:\\Users\\Alice\\Secrets\\token.env'

function hex64(seed) {
  return createHash('sha256').update(seed).digest('hex')
}

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

function makeReadyPreview() {
  const digestA = {
    path: 'src/app.ts',
    rootPath: ABS_ROOT_A,
    exists: true,
    sha256: hex64('digest-a'),
    size: 42,
  }
  const digestB = {
    path: 'src/created.ts',
    rootPath: ABS_ROOT_A,
    exists: true,
    sha256: hex64('digest-b'),
    size: 18,
  }
  const digestC = {
    path: 'docs/removed.md',
    rootPath: ABS_ROOT_B,
    exists: false,
    sha256: null,
    size: null,
  }
  return {
    fingerprint: hex64('preview-fp-1'),
    fileDigests: [digestA, digestB, digestC],
    affectedFiles: [
      {
        path: 'src/app.ts',
        displayPath: `${ABS_ROOT_A}\\src\\app.ts`,
        rootPath: ABS_ROOT_A,
        rootName: 'alpha',
        rootRelativePath: 'src/app.ts',
        action: 'revert',
        status: 'ready',
        beforeText: `export const token = "Bearer ${SECRET}"\nexport const v = 2\n`,
        afterText: `export const token = "Bearer ${SECRET}"\nexport const v = 1\n`,
        editCount: 2,
      },
      {
        path: 'src/created.ts',
        displayPath: `${ABS_ROOT_A}\\src\\created.ts`,
        rootPath: ABS_ROOT_A,
        rootName: 'alpha',
        rootRelativePath: 'src/created.ts',
        action: 'delete',
        status: 'ready',
        beforeText: 'export const created = true\n',
        afterText: null,
        editCount: 1,
      },
      {
        path: 'docs/removed.md',
        displayPath: `${ABS_ROOT_B}\\docs\\removed.md`,
        rootPath: ABS_ROOT_B,
        rootName: 'beta',
        rootRelativePath: 'docs/removed.md',
        action: 'restore',
        status: 'ready',
        beforeText: null,
        afterText: '# Restored\n',
        editCount: 1,
      },
    ],
    conflicts: [],
    roots: [
      { rootPath: ABS_ROOT_A, rootName: 'alpha', fileCount: 2, conflictCount: 0 },
      { rootPath: ABS_ROOT_B, rootName: 'beta', fileCount: 1, conflictCount: 0 },
    ],
    canApply: true,
    alreadyUndone: false,
  }
}

export async function verifyLiveTurnundo(TurnundoService, PortRequestError) {
  const sessionId = 'sess-live-turnundo-1'
  const anchorA = hex64('reply-anchor-a')
  const anchorB = hex64('reply-anchor-b')
  const realToolIds = ['tool-edit-1', 'tool-edit-2']

  // 1. Missing turnTools hook must refuse before calling host.
  const noHookService = new TurnundoService({
    port: {
      async request() {
        throw new Error('must not call host without turnTools hook')
      },
    },
    session: () => sessionId,
  })
  await assert.rejects(() => noHookService.handle(0, 1, { action: 'preview', anchor: anchorA }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  // Mock host state (never touches disk).
  let clock = 1_700_000_000_000
  let currentSession = sessionId
  let currentTurnTools = new Map([
    [anchorA, { sessionId, toolIds: [...realToolIds, 'tool-edit-1'] }],
    [anchorB, { sessionId, toolIds: ['tool-other-1'] }],
  ])
  const calls = []
  let nextPreviewResult = makeReadyPreview()
  let nextUndoHandler = async () => ({
    status: 'applied',
    revertedFiles: ['src/app.ts'],
    deletedFiles: ['src/created.ts'],
    restoredFiles: ['docs/removed.md'],
  })
  let failNext = null

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (failNext) {
          const err = failNext
          failNext = null
          throw err
        }
        if (method === 'sessions.previewUndoTurn') {
          return nextPreviewResult
        }
        if (method === 'sessions.undoTurn') {
          return await nextUndoHandler(params)
        }
        throw new Error(`unexpected host method: ${method}`)
      },
    },
    session(id) {
      if (id !== 0) throw new Error('unknown row')
      return currentSession
    },
    turnTools(id, anchor) {
      if (id !== 0) return undefined
      return currentTurnTools.get(anchor)
    },
  }

  const service = new TurnundoService(ctx, { now: () => clock, ttlMs: 60_000 })

  // 2. Strict input validation: reject arbitrary toolIds, sessionId, expectedDigests, bad ops.
  await assert.rejects(
    () => service.handle(0, 1, { action: 'preview', anchor: anchorA, toolIds: ['forged'] }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'apply',
        anchor: anchorA,
        handle: 'a'.repeat(48),
        confirmed: true,
        expectedDigests: [],
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(() => service.handle(0, 3, { action: 'undo', anchor: anchorA }), {
    name: 'PreviewError',
    code: 'unsupported_op',
  })
  await assert.rejects(() => service.handle(0, 4, { action: 'preview', anchor: 'not-hex' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'apply',
        anchor: anchorA,
        handle: 'a'.repeat(48),
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(calls.length, 0)

  // 3. Read-only preview calls sessions.previewUndoTurn with deduplicated real toolIds and
  //    projects safe display data without leaking digests, fingerprint, toolIds, paths, or secrets.
  const preview = await service.handle(0, 6, { action: 'preview', anchor: anchorA })
  assert.equal(preview.kind, 'preview')
  assert.equal(preview.anchor, anchorA)
  assert.equal(preview.canApply, true)
  assert.equal(preview.alreadyUndone, false)
  assert.equal(preview.incomplete, false)
  assert.match(preview.handle, /^[a-f0-9]{48}$/)
  assert.deepEqual(preview.counts, {
    total: 3,
    revert: 1,
    delete: 1,
    restore: 1,
    conflict: 0,
    unsupported: 0,
  })
  assert.equal(preview.roots.length, 2)
  assert.equal(preview.files.length, 3)
  assert.ok(preview.files[0].preview.includes('- export const v = 2'))
  assert.ok(preview.files[0].preview.includes('+ export const v = 1'))

  const serialized = JSON.stringify(preview)
  assert.ok(!serialized.includes(SECRET), 'secret must be redacted from diff preview')
  assert.ok(!serialized.includes('Alice'), 'absolute host rootPath must never leak')
  assert.ok(!serialized.includes(hex64('preview-fp-1')), 'fingerprint must stay in Node')
  assert.ok(!serialized.includes(hex64('digest-a')), 'fileDigests must stay in Node')
  assert.ok(!serialized.includes('tool-edit-1'), 'toolIds must stay in Node')
  assert.ok(!serialized.includes(sessionId), 'sessionId must stay in Node')
  assert.deepEqual(calls.at(-1), [
    'sessions.previewUndoTurn',
    { sessionId, toolIds: ['tool-edit-1', 'tool-edit-2'] },
  ])

  // 4. Confirmed apply uses exact stored digests & toolIds, and is strictly single-use.
  const applyRes = await service.handle(0, 7, {
    action: 'apply',
    anchor: anchorA,
    handle: preview.handle,
    confirmed: true,
  })
  assert.deepEqual(applyRes, {
    kind: 'applied',
    anchor: anchorA,
    revertedCount: 1,
    deletedCount: 1,
    restoredCount: 1,
    totalCount: 3,
  })
  assert.equal(calls.at(-1)[0], 'sessions.undoTurn')
  assert.deepEqual(calls.at(-1)[1].toolIds, ['tool-edit-1', 'tool-edit-2'])
  assert.equal(calls.at(-1)[1].expectedDigests.length, 3)

  // Replaying the same handle fails without touching host.
  const callCountAfterApply = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 8, {
        action: 'apply',
        anchor: anchorA,
        handle: preview.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callCountAfterApply)

  // 5. Conflict / outside-workspace / incomplete previews must NOT mint a handle.
  nextPreviewResult = {
    fingerprint: hex64('preview-conflict'),
    fileDigests: [{ path: OUTSIDE_FILE, exists: true, sha256: hex64('out'), size: 12 }],
    affectedFiles: [
      {
        path: OUTSIDE_FILE,
        displayPath: OUTSIDE_FILE,
        action: 'revert',
        status: 'conflict',
        reason: 'outside_workspace',
        beforeText: null,
        afterText: null,
        editCount: 1,
      },
    ],
    conflicts: [{ path: OUTSIDE_FILE, reason: 'outside_workspace' }],
    canApply: false,
    alreadyUndone: false,
  }
  const conflictPreview = await service.handle(0, 9, { action: 'preview', anchor: anchorA })
  assert.equal(conflictPreview.canApply, false)
  assert.equal(conflictPreview.handle, null)
  assert.equal(conflictPreview.conflicts.length, 1)
  assert.equal(conflictPreview.conflicts[0].path, '…/Secrets/token.env')
  assert.ok(!JSON.stringify(conflictPreview).includes('Alice'))

  // Incomplete verification (host claims canApply=true but digest missing for affected file) -> forbidden!
  const missingDigestPreview = makeReadyPreview()
  missingDigestPreview.fileDigests = missingDigestPreview.fileDigests.slice(0, 1)
  nextPreviewResult = missingDigestPreview
  const incompletePreview = await service.handle(0, 10, { action: 'preview', anchor: anchorA })
  assert.equal(incompletePreview.incomplete, true)
  assert.equal(incompletePreview.canApply, false)
  assert.equal(incompletePreview.handle, null)

  // Already undone -> no handle.
  nextPreviewResult = { ...makeReadyPreview(), canApply: false, alreadyUndone: true }
  const undonePreview = await service.handle(0, 11, { action: 'preview', anchor: anchorA })
  assert.equal(undonePreview.alreadyUndone, true)
  assert.equal(undonePreview.canApply, false)
  assert.equal(undonePreview.handle, null)

  // 6. Stale response from sessions.undoTurn surfaces changedPaths and mints a fresh handle.
  nextPreviewResult = makeReadyPreview()
  const previewForStale = await service.handle(0, 12, { action: 'preview', anchor: anchorA })
  assert.ok(previewForStale.handle)
  nextUndoHandler = async () => ({
    status: 'stale',
    changedPaths: [`${ABS_ROOT_A}\\src\\app.ts`],
    preview: makeReadyPreview(),
  })
  const staleRes = await service.handle(0, 13, {
    action: 'apply',
    anchor: anchorA,
    handle: previewForStale.handle,
    confirmed: true,
  })
  assert.equal(staleRes.kind, 'stale')
  assert.deepEqual(staleRes.changedPaths, ['…/src/app.ts'])
  assert.ok(!JSON.stringify(staleRes).includes('Alice'))
  assert.ok(staleRes.preview.handle)
  assert.notEqual(staleRes.preview.handle, previewForStale.handle)

  // 6b. Conflict response from sessions.undoTurn surfaces conflicts without minting a handle.
  nextPreviewResult = makeReadyPreview()
  const previewForConflict = await service.handle(0, 120, { action: 'preview', anchor: anchorA })
  nextUndoHandler = async () => ({
    status: 'conflict',
    preview: {
      fingerprint: hex64('conflict-after-apply'),
      fileDigests: [{ path: 'src/app.ts', exists: true, sha256: hex64('c2'), size: 10 }],
      affectedFiles: [
        {
          path: 'src/app.ts',
          displayPath: 'src/app.ts',
          action: 'revert',
          status: 'conflict',
          reason: 'content_mismatch',
          beforeText: null,
          afterText: null,
          editCount: 1,
        },
      ],
      conflicts: [{ path: 'src/app.ts', reason: 'content_mismatch' }],
      canApply: false,
      alreadyUndone: false,
    },
  })
  const conflictApplyRes = await service.handle(0, 121, {
    action: 'apply',
    anchor: anchorA,
    handle: previewForConflict.handle,
    confirmed: true,
  })
  assert.equal(conflictApplyRes.kind, 'conflict')
  assert.equal(conflictApplyRes.preview.canApply, false)
  assert.equal(conflictApplyRes.preview.handle, null)
  assert.equal(conflictApplyRes.preview.conflicts[0].reason, 'content_mismatch')

  // 6c. Refreshing preview for the same turn supersedes the older handle,
  //     and sessionId mismatch between context.session() and turnTools() is rejected.
  nextPreviewResult = makeReadyPreview()
  const oldPreview = await service.handle(0, 122, { action: 'preview', anchor: anchorA })
  const newPreview = await service.handle(0, 123, { action: 'preview', anchor: anchorA })
  assert.notEqual(oldPreview.handle, newPreview.handle)
  const callsBeforeSuperseded = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 124, {
        action: 'apply',
        anchor: anchorA,
        handle: oldPreview.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeSuperseded)
  await service.handle(0, 125, { action: 'discard', handle: newPreview.handle })

  currentTurnTools.set(anchorA, { sessionId: 'other-session-id', toolIds: [...realToolIds] })
  const callsBeforeSessionMismatch = calls.length
  await assert.rejects(() => service.handle(0, 126, { action: 'preview', anchor: anchorA }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  assert.equal(calls.length, callsBeforeSessionMismatch)
  currentTurnTools.set(anchorA, { sessionId, toolIds: [...realToolIds] })

  // 6d. Oversized (>200) affectedFiles list must mark incomplete and refuse apply handle.
  const oversizedFiles = Array.from({ length: 205 }, (_, i) => ({
    path: `src/f-${i}.ts`,
    displayPath: `src/f-${i}.ts`,
    action: 'revert',
    status: 'ready',
    beforeText: 'a\n',
    afterText: 'b\n',
    editCount: 1,
  }))
  const oversizedDigests = oversizedFiles.map((f, i) => ({
    path: f.path,
    exists: true,
    sha256: hex64(`d-${i}`),
    size: 2,
  }))
  nextPreviewResult = {
    fingerprint: hex64('oversized'),
    fileDigests: oversizedDigests,
    affectedFiles: oversizedFiles,
    conflicts: [],
    canApply: true,
    alreadyUndone: false,
  }
  const oversizedRes = await service.handle(0, 127, { action: 'preview', anchor: anchorA })
  assert.equal(oversizedRes.incomplete, true)
  assert.equal(oversizedRes.canApply, false)
  assert.equal(oversizedRes.handle, null)
  assert.equal(oversizedRes.files.length, 200)
  nextPreviewResult = makeReadyPreview()

  // 7. Discarded handle cannot be replayed.
  const discardRes = await service.handle(0, 14, {
    action: 'discard',
    handle: staleRes.preview.handle,
  })
  assert.deepEqual(discardRes, { kind: 'discarded' })
  const callsBeforeDiscardedApply = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'apply',
        anchor: anchorA,
        handle: staleRes.preview.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeDiscardedApply)

  // 8. Expired handle cannot be applied.
  const previewForExpiry = await service.handle(0, 16, { action: 'preview', anchor: anchorA })
  clock += 61_000
  const callsBeforeExpired = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'apply',
        anchor: anchorA,
        handle: previewForExpiry.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeExpired)

  // 9. Turn toolIds change between preview and apply -> conflict, no undoTurn call.
  const previewForDrift = await service.handle(0, 18, { action: 'preview', anchor: anchorA })
  currentTurnTools.set(anchorA, { sessionId, toolIds: ['tool-edit-1', 'tool-edit-3'] })
  const callsBeforeDrift = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 19, {
        action: 'apply',
        anchor: anchorA,
        handle: previewForDrift.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeDrift)
  currentTurnTools.set(anchorA, { sessionId, toolIds: [...realToolIds] })

  // 10. Anchor mismatch / wrong row cannot use handle minted for anchorA.
  const previewForAnchorCheck = await service.handle(0, 20, { action: 'preview', anchor: anchorA })
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'apply',
        anchor: anchorB,
        handle: previewForAnchorCheck.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 11. Concurrent apply on the same handle or same session must never execute twice.
  const previewForRace = await service.handle(0, 22, { action: 'preview', anchor: anchorA })
  const previewOtherTurn = await service.handle(0, 23, { action: 'preview', anchor: anchorB })
  let releaseUndo
  let undoExecutions = 0
  nextUndoHandler = async () => {
    undoExecutions++
    await new Promise((resolve) => {
      releaseUndo = resolve
    })
    return {
      status: 'applied',
      revertedFiles: ['src/app.ts'],
      deletedFiles: [],
      restoredFiles: [],
    }
  }
  const firstApply = service.handle(0, 24, {
    action: 'apply',
    anchor: anchorA,
    handle: previewForRace.handle,
    confirmed: true,
  })
  // Same handle concurrent replay -> conflict.
  await assert.rejects(
    () =>
      service.handle(0, 25, {
        action: 'apply',
        anchor: anchorA,
        handle: previewForRace.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // Different turn in same session while apply is running -> session_busy.
  await assert.rejects(
    () =>
      service.handle(0, 26, {
        action: 'apply',
        anchor: anchorB,
        handle: previewOtherTurn.handle,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  releaseUndo()
  const finished = await firstApply
  assert.equal(finished.kind, 'applied')
  assert.equal(undoExecutions, 1)

  // 12. Host errors map safely without leaking secret messages.
  failNext = makePortError(PortRequestError, {
    code: 'busy',
    message: `Turn running with ${SECRET}`,
  })
  await assert.rejects(
    () => service.handle(0, 27, { action: 'preview', anchor: anchorA }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'session_busy')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // 13. Closed service rejects further calls.
  await service.close()
  await assert.rejects(() => service.handle(0, 28, { action: 'preview', anchor: anchorA }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const opts = {
    define: await testKernelDefines(),
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: turnundoMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-turnundo.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verifyLiveTurnundo(turnundoMod.TurnundoService, rpcMod.PortRequestError)
  console.log('Live turnundo checks passed.')
}
