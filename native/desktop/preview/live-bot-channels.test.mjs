import assert from 'node:assert/strict'
import { join, resolve } from 'node:path'

export async function verifyBotChannelSettings({ BotChannelSettings }) {
  const token = 'very-private-example-token'
  const pairCode = '138792'
  const key = 'plugin:sample-private:tg'
  const rawChannel = {
    channelKey: key,
    pluginId: 'sample-private',
    channelId: 'tg',
    pluginTitle: 'Telegram',
    title: { en: 'Telegram', 'zh-CN': '电报' },
    shortLabel: 'TG',
    state: 'off',
    missingRequiredSettings: [],
    detail: token,
    mode: 'connections',
    config: { enabled: false, ownerIds: ['never-owner'] },
    capabilities: { direct: true, group: true, pairing: true },
    connection: {
      ownerIdentity: 'platform',
      fields: [{ key: 'token', type: 'secret', required: true, title: 'Token' }],
    },
    connections: [],
    pairingCode: { code: pairCode },
  }
  const shared = {
    ...rawChannel,
    title: { en: 'GitHub' },
    channelKey: 'plugin:sample-private:gh',
    channelId: 'gh',
    mode: 'shared',
    connection: null,
  }
  const channels = [rawChannel, shared]
  const bot = { id: 'bot-1', channels: {}, collab: { private: false } }
  const calls = []
  let lastCredentials
  let fail = false
  let copy
  let safe = true
  let ready = true
  let late
  const ctx = {
    locale: () => 'zh-CN',
    port: {
      request: async (method, params) => {
        if (method === 'bots.get') return bot
        if (method === 'bots.channelsList') return channels
        calls.push(method)
        assert.equal(
          params.channelKey,
          method === 'bots.channelConfigure' ? shared.channelKey : key,
        )
        if (method === 'bots.channelConfigure') {
          assert.equal(params.botId, undefined)
          shared.config.enabled = params.config.enabled
          return shared
        }
        assert.equal(params.botId, bot.id)
        if (method === 'bots.channelConnect') {
          lastCredentials = params.credentials
          rawChannel.connections = [
            {
              botId: bot.id,
              id: 'raw-conn',
              state: 'connected',
              set: ['token'],
              identity: { id: 'private-id', label: token },
              fields: { token },
              owners: [{ id: 'raw-owner', label: 'Displayed' }],
              groups: [
                { chatId: 'hidden-chat', title: 'Team', state: 'asking', ask: { text: token } },
              ],
              pairingCode: { code: pairCode },
            },
          ]
          bot.channels[key] = { enabled: true }
        } else if (method === 'bots.channelTest') {
          if (fail) throw Error(token)
          return { ok: true, label: token }
        } else if (method === 'bots.channelPairStart') {
          if (late) await late.promise
          return { code: pairCode, expiresAt: Date.now() + 60_000 }
        } else if (method === 'bots.channelBind') {
          Object.assign(bot.channels[key], params.binding)
        } else if (method === 'bots.channelOwnerUnbind') {
          assert.equal(params.ownerId, 'raw-owner')
          rawChannel.connections[0].owners = []
        } else if (method === 'bots.channelGroupAnswer') {
          assert.equal(params.chatId, 'hidden-chat')
          assert.equal(params.join, true)
          rawChannel.connections[0].groups[0].state = 'joined'
        } else if (method === 'bots.channelDisconnect') {
          rawChannel.connections = []
          bot.channels = {}
        } else assert.fail(method)
        return bot
      },
    },
  }
  let clock = Date.now()
  const service = new BotChannelSettings(ctx, (id) => ready && id === bot.id, {
    now: () => clock,
    protected: async () => safe,
    copy: async (value) => {
      copy = value
    },
  })
  let rev
  const run = async (operation, extra = {}) => {
    const data = await service.handle({
      action: 'channelSettings',
      operation,
      botId: bot.id,
      ...(operation === 'list' ? {} : { confirmed: true, index: 0, revision: rev }),
      ...extra,
    })
    rev = data.revision
    const json = JSON.stringify(data)
    for (const privateValue of [
      token,
      pairCode,
      key,
      'raw-conn',
      'never-owner',
      'raw-owner',
      'hidden-chat',
      'private-id',
    ])
      assert(!json.includes(privateValue))
    return data.channels
  }
  await assert.rejects(() => run('list', { botId: 'unknown' }), { code: 'operation_restricted' })
  await assert.rejects(() => run('list', { channelKey: key }), { code: 'unexpected_field' })
  const initial = await run('list')
  assert.equal(initial[0].title, '电报')
  assert.equal(initial[0].fields[0].secret, true)
  await assert.rejects(() => run('connect', { confirmed: false, fields: [token] }), {
    code: 'operation_restricted',
  })
  await assert.rejects(() => run('connect', { index: 40, fields: [token] }), {
    code: 'invalid_request',
  })
  clock += 301_000
  await assert.rejects(() => run('connect', { fields: [token] }), { code: 'operation_restricted' })
  clock -= 301_000
  const old = rev
  await run('list')
  await assert.rejects(() => run('connect', { revision: old, fields: [token] }), {
    code: 'operation_restricted',
  })
  rawChannel.connection.fields[0].key = 'changed'
  await assert.rejects(() => run('connect', { fields: [token] }), { code: 'conflict' })
  rawChannel.connection.fields[0].key = 'token'
  safe = false
  await assert.rejects(() => run('connect', { fields: [token] }), { code: 'operation_restricted' })
  safe = true
  await run('list')
  await assert.rejects(() => run('connect', { fields: [''] }), { code: 'invalid_request' })
  await run('list')
  assert.deepEqual(calls, [])
  const active = await run('connect', { fields: [token] })
  assert.equal(lastCredentials.token, token)
  assert.equal(active[0].connected, true)
  assert.equal(active[0].fields[0].kept, true)
  assert.equal(active[0].owners[0].name, 'Displayed')
  await run('test')
  fail = true
  await assert.rejects(
    () => run('test'),
    (error) => error.code === 'request_failed' && !error.message.includes(token),
  )
  fail = false
  await run('list')
  await run('pair')
  assert.equal(copy, '/pair ' + pairCode)
  await run('replyMode', { value: 'review_first' })
  assert.equal(bot.channels[key].replyMode, 'review_first')
  await run('acceptGroup', { item: 0 })
  assert.equal(rawChannel.connections[0].groups[0].state, 'joined')
  await run('removeOwner', { item: 0 })
  assert.deepEqual(rawChannel.connections[0].owners, [])
  await run('shared', { index: 1, value: true })
  assert.equal(shared.config.enabled, true)
  bot.collab.private = true
  await run('list')
  await assert.rejects(() => run('replyMode', { value: 'auto' }), { code: 'operation_restricted' })
  await run('list')
  await assert.rejects(() => run('shared', { index: 1, value: true }), {
    code: 'operation_restricted',
  })
  bot.collab.private = false
  await run('list')
  assert.equal((await run('disconnect'))[0].connected, false)
  await run('connect', { fields: [token] })
  ready = false
  await assert.rejects(() => run('disconnect'), { code: 'operation_restricted' })
  ready = true
  late = Promise.withResolvers()
  copy = null
  const pairing = run('pair')
  await new Promise((resolve) => setImmediate(resolve))
  const cancel = { action: 'cancelBotPairing', botId: bot.id, revision: rev }
  assert.equal(service.cancelPairing({ ...cancel, revision: rev - 1 }).cancelled, false)
  assert.equal(service.cancelPairing({ ...cancel, botId: 'different' }).cancelled, false)
  assert.equal(service.cancelPairing(cancel).cancelled, true)
  assert.equal(service.cancelPairing(cancel).cancelled, false)
  late.resolve()
  await assert.rejects(pairing, { code: 'operation_restricted' })
  assert.equal(copy, null)
  await run('list')
  late = Promise.withResolvers()
  const closing = run('pair')
  await new Promise((resolve) => setImmediate(resolve))
  service.close()
  late.resolve()
  await assert.rejects(closing, { code: 'operation_restricted' })
  assert.equal(copy, null)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-bot-channels.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyBotChannelSettings(module)
  console.log('Bot channel settings checks passed.')
}
