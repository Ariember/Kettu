import assert from 'node:assert/strict'
import console from 'node:console'
import path, { join } from 'node:path'

export async function verifyBotChannelSettings({ BotChannelSettings }) {
  const calls = []
  const bot = {
    id: 'bot_1234567890ab',
    name: 'Ops',
    handle: 'ops',
    visibility: 'shared',
    grants: [],
    webhooks: [],
    webhookDeliveries: [],
  }
  const ctx = {
    locale: () => 'en',
    cloud: () => false,
    profile: 'test-profile',
    emit() {},
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'bots.get') return structuredClone(bot)
        throw new Error(`Unexpected method ${method}`)
      },
    },
  }
  const service = new BotChannelSettings(ctx, (id) => id === bot.id, {
    protected: async () => true,
  })
  const listed = await service.handle({
    action: 'channelSettings',
    operation: 'list',
    botId: bot.id,
  })
  assert.equal(listed.botId, bot.id)
  assert.deepEqual(listed.channels, [])
  assert.deepEqual(listed.webhooks.entries, [])
  assert.deepEqual(
    calls.map(([m]) => m),
    ['bots.get'],
  )
  for (const removedOp of ['connect', 'disconnect', 'binding', 'pair', 'channelGroups']) {
    await assert.rejects(
      () =>
        service.handle({
          action: 'channelSettings',
          operation: removedOp,
          botId: bot.id,
          revision: listed.revision,
          index: 0,
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
  }
  service.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-bot-channels.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyBotChannelSettings(module)
  console.log('Bot channel settings checks passed.')
}
