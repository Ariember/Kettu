// Run alone with `node native/desktop/preview/live-reminders.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-reminder-canary-4419'

function makeReminder(overrides = {}) {
  return {
    id: 'rem-1',
    sessionId: 'sess-alpha',
    at: 1_900_000_000_000,
    wall: '2030-03-18T12:00',
    note: 'Check PR review comments',
    setAt: 1_800_000_000_000,
    updatedAt: 1_800_000_000_000,
    status: 'pending',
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

export async function verifyLiveReminders(
  RemindersService,
  PortRequestError,
  DesktopNotifications,
) {
  const calls = []
  const emitted = []
  let nextSetError = null
  let nextUndoError = null
  let failList = false
  const store = new Map()

  const seed = () => {
    store.clear()
    const pending = makeReminder()
    const due = makeReminder({
      id: 'rem-due',
      sessionId: 'sess-beta',
      status: 'due',
      dueAt: 1_800_000_005_000,
      note: 'Deploy staging',
    })
    const done = makeReminder({
      id: 'rem-done',
      sessionId: 'sess-gamma',
      status: 'done',
      doneAt: 1_800_000_010_000,
      how: 'done',
      note: undefined,
    })
    store.set(pending.id, pending)
    store.set(due.id, due)
    store.set(done.id, done)
  }
  seed()

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'reminders.list': {
            if (failList) throw new Error(`db leak: ${SECRET}`)
            return {
              versionedCancel: true,
              nextCursor: null,
              reminders: [
                ...store.values(),
                // Malformed reminder must be filtered out safely.
                { id: '', sessionId: 'sess-bad', at: -1, setAt: 1, status: 'pending' },
              ],
            }
          }
          case 'reminders.set': {
            if (nextSetError) {
              const err = nextSetError
              nextSetError = null
              throw err
            }
            const item = makeReminder({
              id: params.id ?? 'rem-new',
              sessionId: params.sessionId,
              at: params.at,
              wall: params.wall,
              note: params.note === '' ? undefined : params.note,
              updatedAt: 1_800_000_020_000,
              status: 'pending',
            })
            store.set(item.id, item)
            return { reminder: item }
          }
          case 'reminders.cancel': {
            const existing = [...store.values()].find(
              (item) => item.sessionId === params.sessionId && item.status === 'pending',
            )
            if (!existing) return { cancelled: null }
            if (params.id !== existing.id || params.updatedAt !== existing.updatedAt) {
              throw makePortError(PortRequestError, {
                code: 'conflict',
                message: 'Changed',
                data: { reason: 'reminder_changed', reminder: existing },
              })
            }
            store.delete(existing.id)
            return { cancelled: { id: existing.id, updatedAt: existing.updatedAt + 1 } }
          }
          case 'reminders.complete': {
            const existing = store.get(params.id)
            if (!existing) {
              throw makePortError(PortRequestError, {
                code: 'not_found',
                message: 'missing',
              })
            }
            const next = {
              ...existing,
              status: 'done',
              doneAt: 1_800_000_030_000,
              how: params.how,
              updatedAt: existing.updatedAt + 1,
            }
            store.set(next.id, next)
            return { reminder: next }
          }
          case 'reminders.lastReply': {
            return {
              text: `All tests passed.\u0007\nReady for merge.`,
            }
          }
          case 'reminders.undo': {
            if (nextUndoError) {
              const err = nextUndoError
              nextUndoError = null
              throw err
            }
            const restored = makeReminder({
              id: params.id,
              sessionId: params.sessionId,
              updatedAt: params.updatedAt + 1,
            })
            store.set(restored.id, restored)
            return { reminder: restored }
          }
          default:
            throw new Error(`Unexpected host call: ${method}`)
        }
      },
    },
    emit(id, data) {
      emitted.push({ id, data })
    },
  }

  const service = new RemindersService(ctx)

  // 1. list returns sanitized reminders and skips malformed entries.
  const listed = await service.handle(0, 1, { action: 'list' })
  assert.equal(listed.action, 'list')
  assert.equal(listed.supported, true)
  assert.equal(listed.reminders.length, 3)
  assert.deepEqual(calls.at(-1), ['reminders.list', { cursor: null }])
  const many = Array.from({ length: 501 }, (_, i) =>
    makeReminder({
      id: `r-${i}`,
      sessionId: `s-${i}`,
    }),
  )
  const pages = new RemindersService({
    port: {
      async request(method, { cursor }) {
        assert.equal(method, 'reminders.list')
        if (cursor === null) return { reminders: many.slice(0, 500), nextCursor: 'page2' }
        assert.equal(cursor, 'page2')
        return { reminders: many.slice(500), nextCursor: null }
      },
    },
  })
  const readPages = async (reader) => {
    const first = await reader.handle(0, 1, { action: 'list' })
    assert.equal(first.reminders.length, 500)
    assert.ok(first.nextCursor)
    const second = await reader.handle(0, 2, { action: 'list', cursor: first.nextCursor })
    assert.deepEqual(second.reminders, many.slice(500))
    assert.equal(second.nextCursor, null)
    await assert.rejects(reader.handle(0, 3, { action: 'list', cursor: first.nextCursor }), {
      code: 'invalid_request',
    })
  }
  await readPages(pages)
  const legacy = new RemindersService({
    remoteWorkspace: true,
    port: {
      async request(method, params) {
        assert.equal(method, 'reminders.list')
        if ('cursor' in params)
          throw makePortError(PortRequestError, {
            code: 'invalid_params',
            message: 'no parameters',
          })
        return { reminders: many }
      },
    },
  })
  await readPages(legacy)
  await assert.rejects(
    legacy.handle(0, 4, { action: 'cancel', sessionId: 's-1', id: 'r-1', updatedAt: 5 }),
    {
      code: 'unsupported_version',
    },
  )

  // 2. set validates inputs, forwards expected/id/wall/note, and returns projected reminder.
  const setRes = await service.handle(0, 2, {
    action: 'set',
    sessionId: 'sess-alpha',
    at: 1_900_000_060_000,
    wall: '2030-03-18T12:01',
    note: 'Review diff',
    expected: {
      at: 1_900_000_000_000,
      wall: '2030-03-18T12:00',
      note: 'Check PR review comments',
    },
  })
  assert.equal(setRes.action, 'set')
  assert.equal(setRes.ok, true)
  assert.equal(setRes.reminder.note, 'Review diff')
  assert.equal(calls.at(-1)[0], 'reminders.set')
  assert.deepEqual(calls.at(-1)[1].expected, {
    at: 1_900_000_000_000,
    wall: '2030-03-18T12:00',
    note: 'Check PR review comments',
  })

  // Empty note clears note, and expected: null passes through.
  const clearNote = await service.handle(0, 3, {
    action: 'set',
    sessionId: 'sess-alpha',
    at: 1_900_000_120_000,
    note: '',
    expected: null,
  })
  assert.equal(clearNote.ok, true)
  assert.equal(clearNote.reminder.note, undefined)
  assert.equal(calls.at(-1)[1].expected, null)

  // 3. set conflict mapping: reminder_handled and reminder_changed (with conflicting reminder).
  nextSetError = makePortError(PortRequestError, {
    code: 'conflict',
    message: 'Already handled',
    data: { reason: 'reminder_handled' },
  })
  const handledRes = await service.handle(0, 4, {
    action: 'set',
    sessionId: 'sess-beta',
    id: 'rem-due',
    at: 1_900_000_200_000,
  })
  assert.deepEqual(handledRes, {
    action: 'set',
    ok: false,
    reason: 'reminder_handled',
  })

  const remoteChanged = makeReminder({
    id: 'rem-1',
    sessionId: 'sess-alpha',
    at: 1_900_000_500_000,
    wall: '2030-03-18T12:08',
    note: 'Updated on phone',
    updatedAt: 1_800_000_050_000,
  })
  nextSetError = makePortError(PortRequestError, {
    code: 'conflict',
    message: 'Changed elsewhere',
    data: { reason: 'reminder_changed', reminder: remoteChanged },
  })
  const changedRes = await service.handle(0, 5, {
    action: 'set',
    sessionId: 'sess-alpha',
    at: 1_900_000_300_000,
    expected: { at: 1_900_000_000_000 },
  })
  assert.equal(changedRes.action, 'set')
  assert.equal(changedRes.ok, false)
  assert.equal(changedRes.reason, 'reminder_changed')
  assert.equal(changedRes.reminder.note, 'Updated on phone')
  assert.equal(changedRes.reminder.at, 1_900_000_500_000)

  // 4. cancel, complete, lastReply, undo (including undo reminder_handled conflict).
  const cancel = {
    action: 'cancel',
    sessionId: 'sess-alpha',
    id: 'rem-1',
    updatedAt: makeReminder().updatedAt,
  }
  await assert.rejects(service.handle(0, 6, { action: 'cancel', sessionId: 'sess-alpha' }), {
    code: 'invalid_request',
  })
  await assert.rejects(service.handle(0, 6, { ...cancel, updatedAt: 1 }), { code: 'conflict' })
  assert.ok(store.has('rem-1'))
  const cancelled = await service.handle(0, 6, cancel)
  assert.equal(cancelled.ok, true)
  assert.ok(cancelled.cancelled)

  const cancelledNone = await service.handle(0, 7, { ...cancel, sessionId: 'sess-missing' })
  assert.deepEqual(cancelledNone, { action: 'cancel', ok: true, cancelled: null })

  const completed = await service.handle(0, 8, {
    action: 'complete',
    sessionId: 'sess-beta',
    id: 'rem-due',
    how: 'opened',
  })
  assert.equal(completed.ok, true)
  assert.equal(completed.reminder.status, 'done')
  assert.equal(completed.reminder.how, 'opened')

  const reply = await service.handle(0, 9, { action: 'lastReply', sessionId: 'sess-beta' })
  assert.equal(reply.supported, true)
  assert.equal(reply.text, 'All tests passed.\nReady for merge.')

  const undone = await service.handle(0, 10, {
    action: 'undo',
    sessionId: 'sess-alpha',
    id: cancelled.cancelled.id,
    updatedAt: cancelled.cancelled.updatedAt,
  })
  assert.equal(undone.ok, true)
  assert.equal(undone.reminder.id, cancelled.cancelled.id)

  nextUndoError = makePortError(PortRequestError, {
    code: 'conflict',
    message: 'Already handled',
    data: { reason: 'reminder_handled' },
  })
  const undoConflict = await service.handle(0, 11, {
    action: 'undo',
    sessionId: 'sess-alpha',
    id: 'rem-1',
    updatedAt: 1_800_000_000_001,
  })
  assert.deepEqual(undoConflict, {
    action: 'undo',
    ok: false,
    reminder: null,
    reason: 'reminder_handled',
  })

  // 5. Strict validation and secret-safe error mapping.
  await assert.rejects(() => service.handle(0, 12, { action: 'list', extra: 1 }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })
  await assert.rejects(() => service.handle(0, 13, { action: 'unknown' }), {
    name: 'PreviewError',
    code: 'unsupported_op',
  })
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'set',
        sessionId: 'sess-alpha',
        at: 1_900_000_000_000,
        wall: '2026-02-30T09:00',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'complete',
        sessionId: 'sess-beta',
        id: 'rem-due',
        how: 'invalid',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  failList = true
  await assert.rejects(
    () => service.handle(0, 16, { action: 'list' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failList = false

  // 6. Push events (`reminder.changed`) project cleanly and stop after close().
  emitted.length = 0
  service.receive({
    type: 'reminder.changed',
    reminder: makeReminder({ id: 'rem-push', status: 'due' }),
  })
  service.receive({ type: 'reminder.changed', removedId: 'rem-push' })
  // Malformed event is ignored silently.
  service.receive({ type: 'reminder.changed', removedId: '   ' })
  assert.equal(emitted.length, 2)
  assert.equal(emitted[0].id, 0)
  assert.equal(emitted[0].data.event, 'changed')
  assert.equal(emitted[0].data.reminder.id, 'rem-push')
  assert.equal(emitted[0].data.reminder.status, 'due')
  assert.deepEqual(emitted[1].data, { event: 'changed', removedId: 'rem-push' })
  service.receive({ type: 'reminder.changed', storageWarning: true })
  assert.deepEqual(emitted[2].data, { event: 'storageWarning' })

  const zone = process.env.TZ
  try {
    process.env.TZ = 'America/New_York'
    for (const [wall, utc] of [
      ['2026-03-08T09:00', '2026-03-08T13:00Z'],
      ['2026-11-01T09:00', '2026-11-01T14:00Z'],
    ]) {
      await service.handle(0, 17, {
        action: 'set',
        sessionId: 's-dst',
        at: Date.parse(utc) + 3600000,
        wall,
      })
      assert.equal(calls.at(-1)[1].at, Date.parse(utc))
    }
    const kept = Date.parse('2026-11-01T06:30Z')
    await service.handle(0, 17, {
      action: 'set',
      sessionId: 's-dst',
      at: kept,
      wall: '2026-11-01T01:30',
      expected: { at: kept },
    })
    assert.equal(calls.at(-1)[1].at, kept)
    assert.equal(calls.at(-1)[1].wall, undefined)
    const remote = new RemindersService({ ...ctx, remoteWorkspace: true })
    await remote.handle(0, 17, {
      action: 'set',
      sessionId: 's-dst',
      at: kept,
      wall: '2026-11-01T01:30',
    })
    assert.equal(calls.at(-1)[1].at, kept)
  } finally {
    if (zone === undefined) delete process.env.TZ
    else process.env.TZ = zone
  }

  await service.close()
  emitted.length = 0
  service.receive({ type: 'reminder.changed', removedId: 'rem-after-close' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 17, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 7. Older remote hosts (`unknown_method`) degrade cleanly and stop issuing RPC calls.
  let oldHostCalls = 0
  const oldHost = new RemindersService({
    port: {
      async request(method) {
        oldHostCalls += 1
        throw makePortError(PortRequestError, {
          code: 'unknown_method',
          message: `Unknown method "${method}"`,
        })
      },
    },
    emit() {},
  })
  const degradedList = await oldHost.handle(0, 1, { action: 'list' })
  assert.deepEqual(degradedList, { action: 'list', supported: false, reminders: [] })
  assert.equal(oldHostCalls, 1)

  // Subsequent actions short-circuit without hitting the old host again.
  const degradedSet = await oldHost.handle(0, 2, {
    action: 'set',
    sessionId: 'sess-alpha',
    at: 1_900_000_000_000,
  })
  assert.deepEqual(degradedSet, { action: 'set', ok: false, reason: 'unsupported' })
  const degradedReply = await oldHost.handle(0, 3, {
    action: 'lastReply',
    sessionId: 'sess-alpha',
  })
  assert.deepEqual(degradedReply, {
    action: 'lastReply',
    sessionId: 'sess-alpha',
    supported: false,
    text: null,
  })
  assert.equal(oldHostCalls, 1)

  // 8. Notification event preserves reminderId without leaking reminder note text.
  if (DesktopNotifications) {
    const notifications = new DesktopNotifications()
    const events = []
    notifications.listen((event) => events.push(event))
    assert.equal(
      notifications.handle({
        type: 'host:attention',
        kind: 'turn-ended',
        sessionId: 'sess-alpha',
        reminder: { id: 'rem-due-7', note: SECRET },
        soundScenario: 'approval',
        title: SECRET,
        body: SECRET,
      }),
      true,
    )
    assert.equal(events.length, 1)
    assert.deepEqual(events[0], {
      event: 'attention',
      kind: 'turn-ended',
      scenario: 'approval',
      sessionId: 'sess-alpha',
      reminderId: 'rem-due-7',
    })
    assert.equal(JSON.stringify(events[0]).includes(SECRET), false)
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: remMod }, { module: rpcMod }, { module: notifMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-reminders.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-notifications.ts'), opts),
  ])
  await verifyLiveReminders(
    remMod.RemindersService,
    rpcMod.PortRequestError,
    notifMod.DesktopNotifications,
  )
  console.log('Live reminders checks passed.')
}
