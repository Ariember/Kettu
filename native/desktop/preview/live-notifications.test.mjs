// Isolated unit verification for `native/desktop/preview/live-notifications.ts`.
// Run standalone with `node native/desktop/preview/live-notifications.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { join, resolve } from 'node:path'
import { runnerImport } from 'vite'

const {
  module: { DesktopNotifications, PLAN_LIMIT_REPEAT_MS },
} = await runnerImport(join(import.meta.dirname, 'live-notifications.ts'), {
  configFile: false,
  envDir: false,
  logLevel: 'silent',
  resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
})

const canary = 'secret-canary-token-987654'

// 1. Badge, sound, and session/task attention filtering + privacy boundary
{
  let now = 1_000_000
  const notifications = new DesktopNotifications(() => now)
  const events = []
  const unsub = notifications.listen((event) => events.push(event))

  assert.equal(notifications.badge, 0)
  assert.equal(notifications.handle({ type: 'host:badge', count: 4 }), true)
  assert.equal(notifications.badge, 4)
  assert.deepEqual(events.shift(), { event: 'badge', count: 4 })

  // Invalid counts, sound scenarios, or malformed attention messages are ignored safely.
  assert.equal(notifications.handle({ type: 'host:badge', count: -1 }), true)
  assert.equal(notifications.handle({ type: 'host:sound', scenario: 'unknown' }), true)
  assert.equal(notifications.handle({ type: 'host:attention', kind: 'error', title: canary }), true)
  assert.equal(notifications.handle({ type: 'host:ready' }), false)
  assert.equal(events.length, 0)

  assert.equal(notifications.handle({ type: 'host:sound', scenario: 'bot' }), true)
  assert.deepEqual(events.shift(), { event: 'sound', scenario: 'bot' })

  assert.equal(
    notifications.handle({
      type: 'host:attention',
      kind: 'turn-ended',
      sessionId: 'sess-1',
      soundScenario: 'subtask',
      title: canary,
      body: canary,
    }),
    true,
  )
  const turnEvent = events.shift()
  assert.deepEqual(turnEvent, {
    event: 'attention',
    kind: 'turn-ended',
    scenario: 'subtask',
    sessionId: 'sess-1',
  })
  assert.equal(JSON.stringify(turnEvent).includes(canary), false)

  // Task attention preserves valid relatedSessionId separately from taskId.
  assert.equal(
    notifications.handle({
      type: 'host:attention',
      kind: 'task-needs-you',
      taskId: 'task-1',
      sessionId: 'sess-rel',
      title: canary,
      body: canary,
    }),
    true,
  )
  assert.deepEqual(events.shift(), {
    event: 'attention',
    kind: 'task-needs-you',
    scenario: 'approval',
    taskId: 'task-1',
    relatedSessionId: 'sess-rel',
  })

  // 2. Plan-limit deduplication: 30-minute window per (key, level), never leaking key.
  const planLimit = (key, level, sessionId) => ({
    type: 'host:attention',
    kind: 'plan-limit',
    agentId: 'codex',
    key,
    level,
    usedPercent: level === 'reached' ? 100 : 90,
    ...(sessionId ? { sessionId } : {}),
    title: canary,
    body: canary,
  })

  assert.equal(notifications.handle(planLimit(canary, 'near')), true)
  const firstLimit = events.shift()
  assert.deepEqual(firstLimit, {
    event: 'attention',
    kind: 'plan-limit',
    scenario: 'turnEnded',
    level: 'near',
  })
  assert.equal(JSON.stringify(firstLimit).includes(canary), false)

  // Same key + level within 30 minutes is deduplicated.
  now += 60_000
  assert.equal(notifications.handle(planLimit(canary, 'near')), true)
  assert.equal(events.length, 0)

  // Escalation to reached or another account key is allowed immediately.
  assert.equal(notifications.handle(planLimit(canary, 'reached', 'sess-stopped')), true)
  assert.deepEqual(events.shift(), {
    event: 'attention',
    kind: 'plan-limit',
    scenario: 'error',
    sessionId: 'sess-stopped',
    level: 'reached',
  })

  assert.equal(notifications.handle(planLimit('claude:5h', 'near')), true)
  assert.deepEqual(events.shift(), {
    event: 'attention',
    kind: 'plan-limit',
    scenario: 'turnEnded',
    level: 'near',
  })

  // Once 30 minutes pass, the original (key, level) can notify again.
  now += PLAN_LIMIT_REPEAT_MS
  assert.equal(notifications.handle(planLimit(canary, 'near')), true)
  assert.deepEqual(events.shift(), {
    event: 'attention',
    kind: 'plan-limit',
    scenario: 'turnEnded',
    level: 'near',
  })

  // 3. Desktop update notifications: once per version, bounded, stage-aware.
  assert.equal(notifications.notifyUpdate('', 'ready'), false)
  assert.equal(notifications.notifyUpdate('0.2.0\nmalicious', 'ready'), false)
  assert.equal(notifications.notifyUpdate('0.2.0', 'invalid'), false)
  assert.equal(notifications.notifyUpdate('0.2.0', 'available'), true)
  assert.deepEqual(events.shift(), { event: 'update', stage: 'available' })
  // Duplicate notification for the same version (even at a later stage) is suppressed.
  assert.equal(notifications.notifyUpdate('0.2.0', 'ready'), false)
  assert.equal(events.length, 0)
  // A newer version notifies again.
  assert.equal(notifications.notifyUpdate('0.2.1', 'ready'), true)
  assert.deepEqual(events.shift(), { event: 'update', stage: 'ready' })

  // 4. Plugin notifications: sanitized display name, bounded to 48 chars, rejects empty.
  assert.equal(notifications.notifyPlugin(''), false)
  assert.equal(notifications.notifyPlugin('  \u0007\n\t  '), false)
  assert.equal(notifications.notifyPlugin('  Slack\u202e\nNotifier  '), true)
  assert.deepEqual(events.shift(), { event: 'plugin', plugin: 'Slack Notifier' })
  assert.equal(notifications.notifyPlugin('A'.repeat(80)), true)
  assert.deepEqual(events.shift(), { event: 'plugin', plugin: 'A'.repeat(48) })

  unsub()
  assert.equal(notifications.notifyPlugin('IgnoredAfterUnsub'), true)
  assert.equal(events.length, 0)
}

console.log('live-notifications.test.mjs passed')
