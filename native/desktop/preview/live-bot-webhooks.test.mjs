import assert from 'node:assert/strict'
import { join, resolve } from 'node:path'

export async function verifyBotWebhooks({ BotChannelSettings }) {
  const secret1 = 'whsec_first_super_secret_value_1234567890'
  const secret2 = 'whsec_second_rotated_secret_value_9876543210'
  const hookId1 = 'hookEntryId0123456789abcd'
  const baseUrl = 'https://relay.example.test/webhooks/'
  const callbackSecretQuery = 'https://hooks.example.test/done?api_key=leak-me-not'
  const projectPath = '/Users/alice/secret-repo'

  const bot = {
    id: 'bot-wh-1',
    handle: 'ops',
    grants: [
      { kind: 'project', hostId: null, path: projectPath, name: 'ops-repo', level: 'write' },
    ],
    channels: {},
    collab: { private: false },
    webhookBaseUrl: baseUrl,
    webhookSource: 'own-relay',
    webhookUnavailable: null,
    webhookBursts: [],
    grantHolds: [],
    webhooks: [],
    webhookDeliveries: [],
  }

  let copiedText = null
  let clock = 1_700_000_000_000
  const rpcCalls = []
  let activeWrites = 0
  let maxConcurrentWrites = 0

  const ctx = {
    locale: () => 'zh-CN',
    port: {
      request: async (method, params) => {
        rpcCalls.push({ method, params })
        if (method === 'bots.get') return structuredClone(bot)
        if (method === 'bots.channelsList') return []

        if (method === 'bots.webhookCreate') {
          activeWrites++
          maxConcurrentWrites = Math.max(maxConcurrentWrites, activeWrites)
          await new Promise((r) => setTimeout(r, 5))
          activeWrites--
          assert.equal(params.botId, bot.id)
          const hook = {
            id: hookId1,
            name: params.webhook.name,
            instruction: params.webhook.instruction,
            maxLevel: params.webhook.maxLevel ?? 'read',
            callbackUrl: params.webhook.callbackUrl ?? null,
            enabled: true,
            authMode: params.webhook.authMode ?? 'signature',
            ...(params.webhook.authHeader ? { authHeader: params.webhook.authHeader } : {}),
            ...(params.webhook.project ? { project: params.webhook.project } : {}),
            ...(params.webhook.start ? { start: params.webhook.start } : {}),
            ...(params.webhook.callsPerMinute !== undefined &&
            params.webhook.callsPerMinute !== null
              ? { callsPerMinute: params.webhook.callsPerMinute }
              : {}),
            createdAt: clock,
            secretAt: clock,
          }
          bot.webhooks = [...bot.webhooks, hook]
          return {
            bot: structuredClone(bot),
            webhookId: hookId1,
            url: `${baseUrl}${hookId1}`,
            secret: secret1,
          }
        }

        if (method === 'bots.webhookUpdate') {
          activeWrites++
          maxConcurrentWrites = Math.max(maxConcurrentWrites, activeWrites)
          await new Promise((r) => setTimeout(r, 5))
          activeWrites--
          assert.equal(params.botId, bot.id)
          assert.equal(params.webhookId, hookId1)
          const hook = bot.webhooks.find((h) => h.id === hookId1)
          assert(hook)
          Object.assign(hook, params.changes)
          if (params.changes.project === null) delete hook.project
          if (params.changes.authHeader === null) delete hook.authHeader
          if (params.changes.start === null) delete hook.start
          if (params.changes.callsPerMinute === null) delete hook.callsPerMinute
          if (params.changes.sessionIdleMinutes === null) delete hook.sessionIdleMinutes
          return structuredClone(bot)
        }

        if (method === 'bots.webhookRotate') {
          assert.equal(params.botId, bot.id)
          assert.equal(params.webhookId, hookId1)
          const hook = bot.webhooks.find((h) => h.id === hookId1)
          hook.secretAt = clock
          return {
            bot: structuredClone(bot),
            url: `${baseUrl}${hookId1}`,
            secret: secret2,
          }
        }

        if (method === 'bots.webhookRemove') {
          assert.equal(params.botId, bot.id)
          assert.equal(params.webhookId, hookId1)
          bot.webhooks = bot.webhooks.filter((h) => h.id !== hookId1)
          bot.webhookDeliveries = bot.webhookDeliveries.filter((d) => d.webhookId !== hookId1)
          return structuredClone(bot)
        }

        if (method === 'bots.webhookCalls') {
          assert.equal(params.botId, bot.id)
          assert.equal(params.webhookId, hookId1)
          return {
            calls: [
              {
                id: 'deliv_older_999',
                webhookId: hookId1,
                at: clock - 90_000,
                status: 'rejected',
                cause: 'too_many',
              },
              {
                id: 'deliv_older_998',
                webhookId: hookId1,
                at: clock - 120_000,
                status: 'accepted',
                outcome: 'opened',
                requestId: 'req_older_998',
                result: 'done',
                callback: 'sent',
              },
            ],
            requests: [
              {
                id: 'req_older_998',
                botId: bot.id,
                title: '#42 CI Watch',
                targetHostId: null,
                sessionId: 'sess_older_998',
                source: { kind: 'webhook', webhookKey: 'order-42' },
              },
            ],
            before: null,
          }
        }

        if (method === 'bots.requests') {
          assert.equal(params.botId, bot.id)
          const all = [
            {
              id: 'req_recent_0',
              botId: bot.id,
              title: '#7 CI Watch',
              targetHostId: null,
              sessionId: 'sess_recent_0',
              source: { kind: 'webhook' },
            },
            {
              id: 'req_remote_1',
              botId: bot.id,
              title: 'Remote deploy',
              targetHostId: 'host-remote-1',
              sessionId: 'sess_remote_1',
              source: { kind: 'webhook' },
            },
          ]
          const filtered = params.requestId ? all.filter((r) => r.id === params.requestId) : all
          return { requests: filtered, before: null }
        }

        if (method === 'bots.grantConfirm') {
          assert.equal(params.botId, bot.id)
          assert.deepEqual(params.grant, { kind: 'webhook', webhookId: hookId1 })
          bot.grantHolds = []
          return structuredClone(bot)
        }

        assert.fail(`Unexpected RPC: ${method}`)
      },
    },
  }

  const service = new BotChannelSettings(ctx, (id) => id === bot.id, {
    now: () => clock,
    protected: async () => true,
    copy: async (text) => {
      copiedText = text
    },
  })

  let rev
  const run = async (operation, extra = {}) => {
    const data = await service.handle({
      action: 'channelSettings',
      operation,
      botId: bot.id,
      ...(operation === 'list' ? {} : { revision: rev }),
      ...extra,
    })
    rev = data.revision
    const json = JSON.stringify(data)
    for (const leaked of [
      secret1,
      secret2,
      hookId1,
      `${baseUrl}${hookId1}`,
      'leak-me-not',
      projectPath,
      'deliv_older_999',
      'deliv_older_998',
    ]) {
      assert(!json.includes(leaked), `Wire response leaked sensitive value: ${leaked}`)
    }
    return data
  }

  // 1. Initial list shows relay availability and masked host without exposing IDs.
  const init = await run('list')
  assert.equal(init.webhooks.available, true)
  assert.equal(init.webhooks.source, 'own-relay')
  assert.equal(init.webhooks.addressMask, 'https://relay.example.test/…')
  assert.equal(init.webhooks.tunable, true)
  assert.deepEqual(init.webhooks.entries, [])
  assert.equal(init.webhooks.madeSecret, null)

  // 2. Create webhook WITHOUT extra confirmed flag (matches upstream NewWebhookPage).
  await assert.rejects(
    () => run('webhookCreate', { confirmed: true, webhook: { name: 'CI', instruction: 'Run' } }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () => run('webhookCreate', { webhook: { name: '   ', instruction: 'Run' } }),
    { code: 'invalid_request' },
  )
  const created = await run('webhookCreate', {
    webhook: {
      name: 'Deploy failed',
      instruction: 'Check deploy logs and fix if safe',
      projectIndex: 0,
      authMode: 'token',
      authHeader: 'X-Custom-Token',
      callsPerMinute: 30,
    },
  })
  assert.equal(created.createdWebhookIndex, 0)
  assert.equal(created.webhooks.entries.length, 1)
  assert.equal(created.webhooks.entries[0].name, 'Deploy failed')
  assert.equal(created.webhooks.entries[0].projectIndex, 0)
  assert.equal(created.webhooks.entries[0].authMode, 'token')
  assert.equal(created.webhooks.entries[0].authHeader, 'x-custom-token')
  assert.equal(created.webhooks.entries[0].callsPerMinute, 30)
  assert.deepEqual(created.webhooks.madeSecret, {
    webhookIndex: 0,
    authMode: 'token',
    authHeader: 'x-custom-token',
    hasTokenUrl: true,
    hasAddress: true,
  })

  // 3. Host-side clipboard copy for url, secret, tokenUrl and curl example.
  const copyUrl = await run('webhookCopy', { index: 0, kind: 'url' })
  assert.equal(copyUrl.copied, 'url')
  assert.equal(copiedText, `${baseUrl}${hookId1}`)

  const copySecret = await run('webhookCopy', { index: 0, kind: 'secret' })
  assert.equal(copySecret.copied, 'secret')
  assert.equal(copiedText, secret1)

  const copyTokenUrl = await run('webhookCopy', { index: 0, kind: 'tokenUrl' })
  assert.equal(copyTokenUrl.copied, 'tokenUrl')
  assert.equal(copiedText, `${baseUrl}${hookId1}?token=${encodeURIComponent(secret1)}`)

  const copyExample = await run('webhookCopy', { index: 0, kind: 'example' })
  assert.equal(copyExample.copied, 'example')
  assert(copiedText.includes(`${baseUrl}${hookId1}`))
  assert(copiedText.includes('x-custom-token: $SECRET'))
  assert(!copiedText.includes(secret1))

  // 4. Dismiss one-time secret clears it permanently; subsequent secret copy is restricted.
  const dismissed = await run('webhookDismissSecret')
  assert.equal(dismissed.webhooks.madeSecret, null)
  await assert.rejects(() => run('webhookCopy', { index: 0, kind: 'secret' }), {
    code: 'operation_restricted',
  })

  // 5. Update webhook WITHOUT extra confirmation: instruction, callbackUrl (query redacted on wire),
  // authMode, maxLevel, startAgentId, enabled, sessionIdleMinutes cleanup.
  bot.webhooks[0].sessionIdleMinutes = 60
  bot.webhookBursts = [{ webhookId: hookId1, at: clock - 5_000, calls: 42 }]
  await run('list')
  const updated = await run('webhookUpdate', {
    index: 0,
    changes: {
      name: 'CI Watch',
      instruction: 'Inspect failing CI job',
      enabled: false,
      maxLevel: 'full',
      authMode: 'signature',
      authHeader: null,
      callbackUrl: callbackSecretQuery,
      projectIndex: null,
      startAgentId: 'codex',
      callsPerMinute: null,
      sessionIdleMinutes: null,
    },
  })
  const entry = updated.webhooks.entries[0]
  assert.equal(entry.name, 'CI Watch')
  assert.equal(entry.enabled, false)
  assert.equal(entry.maxLevel, 'full')
  assert.equal(entry.authMode, 'signature')
  assert.equal(entry.authHeader, null)
  assert.equal(entry.hasCallback, true)
  assert.equal(entry.callbackDisplay, 'https://hooks.example.test/done?…')
  assert.equal(entry.projectIndex, null)
  assert.equal(entry.startAgentId, 'codex')
  assert.equal(entry.callsPerMinute, null)
  assert.equal(entry.sessionIdleMinutes, null)
  assert.deepEqual(entry.burst, { at: clock - 5_000, calls: 42 })

  // 6. Grant hold + confirmGrant works via bots.grantConfirm.
  bot.grantHolds = [{ kind: 'webhook', webhookId: hookId1, was: 'commands' }]
  const heldView = await run('list')
  assert.equal(heldView.webhooks.entries[0].grantHeld, true)
  assert.equal(heldView.webhooks.entries[0].maxLevel, 'read')
  const confirmedGrant = await run('webhookConfirmGrant', { index: 0 })
  assert.equal(confirmedGrant.webhooks.entries[0].grantHeld, false)
  assert.equal(confirmedGrant.webhooks.entries[0].maxLevel, 'full')

  // 7. Paginated webhook calls via bots.webhookCalls keep cursors on host & resolve session jump.
  bot.webhookDeliveries = Array.from({ length: 20 }, (_, i) => ({
    id: `deliv_recent_${i}`,
    webhookId: hookId1,
    at: clock - i * 1_000,
    status: 'accepted',
    outcome: 'opened',
    ...(i === 0 ? { requestId: 'req_recent_0' } : i === 1 ? { requestId: 'req_remote_1' } : {}),
    result: 'done',
  }))
  const beforePage = await run('list')
  assert.equal(beforePage.webhooks.entries[0].deliveries.length, 20)
  assert.equal(beforePage.webhooks.entries[0].hasMoreCalls, true)
  assert.equal(beforePage.webhooks.entries[0].deliveries[0].canOpenSession, true)
  assert.equal(beforePage.webhooks.entries[0].deliveries[0].workMark, '#7')
  // Remote work session is never openable as a local session.
  assert.equal(beforePage.webhooks.entries[0].deliveries[1].canOpenSession, false)
  assert.equal(beforePage.webhooks.entries[0].deliveries[2].canOpenSession, false)
  // List response never leaks raw sessionIds or requestIds.
  assert(!JSON.stringify(beforePage).includes('sess_recent_0'))
  assert(!JSON.stringify(beforePage).includes('req_recent_0'))

  const paged = await run('webhookCalls', { index: 0 })
  assert.equal(paged.webhooks.entries[0].deliveries.length, 22)
  assert.equal(paged.webhooks.entries[0].hasMoreCalls, false)
  assert.equal(paged.webhooks.entries[0].deliveries[20].cause, 'too_many')
  assert.equal(paged.webhooks.entries[0].deliveries[20].canOpenSession, false)
  assert.equal(paged.webhooks.entries[0].deliveries[21].callback, 'sent')
  assert.equal(paged.webhooks.entries[0].deliveries[21].canOpenSession, true)
  assert.equal(paged.webhooks.entries[0].deliveries[21].workMark, 'order-42')

  // Click-time webhookOpenSession resolves local session target; rejects remote or missing.
  const openedRecent = await run('webhookOpenSession', { index: 0, item: 0 })
  assert.deepEqual(openedRecent.openTarget, {
    kind: 'session',
    botId: bot.id,
    sessionId: 'sess_recent_0',
  })
  const openedOlder = await run('webhookOpenSession', { index: 0, item: 21 })
  assert.deepEqual(openedOlder.openTarget, {
    kind: 'session',
    botId: bot.id,
    sessionId: 'sess_older_998',
  })
  await assert.rejects(() => run('webhookOpenSession', { index: 0, item: 1 }), {
    code: 'operation_restricted',
  })
  await run('list')
  await assert.rejects(() => run('webhookOpenSession', { index: 0, item: 2 }), {
    code: 'not_found',
  })
  await run('list')

  // 8. Rotate secret REQUIRES confirmed: true (upstream AlertDialog).
  await assert.rejects(() => run('webhookRotate', { index: 0, confirmed: false }), {
    code: 'operation_restricted',
  })
  clock += 10_000
  const rotated = await run('webhookRotate', { index: 0, confirmed: true })
  assert.equal(rotated.webhooks.entries[0].secretAt, clock)
  assert.equal(rotated.webhooks.madeSecret.webhookIndex, 0)
  assert.equal(rotated.webhooks.madeSecret.hasTokenUrl, false)
  await run('webhookCopy', { index: 0, kind: 'secret' })
  assert.equal(copiedText, secret2)

  // Expired one-time secret cannot be copied.
  clock += 11 * 60_000
  await assert.rejects(() => run('webhookCopy', { index: 0, kind: 'secret' }), {
    code: 'operation_restricted',
  })
  clock -= 11 * 60_000
  await run('list')

  // 9. Remove webhook REQUIRES confirmed: true (upstream AlertDialog).
  await assert.rejects(() => run('webhookRemove', { index: 0, confirmed: false }), {
    code: 'operation_restricted',
  })
  const removed = await run('webhookRemove', { index: 0, confirmed: true })
  assert.deepEqual(removed.webhooks.entries, [])
  assert.equal(removed.webhooks.madeSecret, null)

  // 10. Unavailable relay states are faithfully projected and block create.
  bot.webhookBaseUrl = null
  bot.webhookUnavailable = 'own_relay_upgrade_required'
  const upgrade = await run('list')
  assert.equal(upgrade.webhooks.available, false)
  assert.equal(upgrade.webhooks.unavailable, 'own_relay_upgrade_required')
  await assert.rejects(
    () => run('webhookCreate', { webhook: { name: 'Blocked', instruction: 'Nope' } }),
    { code: 'operation_restricted' },
  )

  assert.equal(maxConcurrentWrites, 1)
  service.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-bot-channels.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyBotWebhooks(module)
  console.log('Bot webhook settings checks passed.')
}
