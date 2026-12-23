import assert from 'node:assert/strict'
import { join, resolve } from 'node:path'
import { verifyBotWebhooks } from './live-bot-webhooks.test.mjs'

export async function verifyBotChannelSettings({ BotChannelSettings }) {
  const token = 'very-private-example-token'
  const pairCode = '138792'
  const key = 'plugin:sample-private:tg'
  const projectPath = '/Users/alice/work-project'
  const rawChannel = {
    channelKey: key,
    pluginId: 'sample-private',
    channelId: 'tg',
    pluginTitle: 'Telegram',
    title: { en: 'Telegram', 'zh-CN': '电报' },
    shortLabel: 'TG',
    howToAsk: '@{{handle}} check this',
    state: 'off',
    missingRequiredSettings: [],
    detail: token,
    mode: 'connections',
    config: { enabled: false, ownerIds: ['never-owner'] },
    capabilities: { direct: true, group: true, pairing: true, scopes: true },
    roles: [
      { id: 'owner', default: 'act', choices: ['ask', 'act'] },
      { id: 'member', title: { en: 'Member', 'zh-CN': '群成员' }, default: 'ask' },
    ],
    connection: {
      noun: { en: 'bot', 'zh-CN': '机器人' },
      help: { en: 'Create a bot in BotFather.', 'zh-CN': '在 BotFather 创建机器人。' },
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
    roles: undefined,
    connection: null,
  }
  const legacy = {
    ...rawChannel,
    title: { en: 'LegacyChat' },
    channelKey: 'plugin:sample-private:old',
    channelId: 'old',
    mode: 'legacy',
    roles: undefined,
    connection: null,
  }
  const channels = [rawChannel, shared, legacy]
  const bot = {
    id: 'bot-1',
    handle: 'coder',
    grants: [
      { kind: 'project', hostId: null, path: projectPath, name: 'work-project', level: 'write' },
    ],
    channels: {},
    channelReplies: [],
    grantHolds: [],
    collab: { private: false },
  }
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
        if (method === 'bots.get') return structuredClone(bot)
        if (method === 'bots.channelsList') return structuredClone(channels)
        calls.push(method)
        if (method === 'bots.channelReplyAnswer') {
          assert.equal(params.botId, bot.id)
          assert.equal(params.replyId, 'reply-secret-id')
          assert.equal(params.action, 'send')
          bot.channelReplies = []
          return structuredClone(bot)
        }
        if (method === 'bots.grantConfirm') {
          assert.equal(params.botId, bot.id)
          assert.deepEqual(params.grant, { kind: 'channel', channelKey: key })
          bot.grantHolds = []
          return structuredClone(bot)
        }
        assert.equal(
          params.channelKey,
          method === 'bots.channelConfigure' ? shared.channelKey : key,
        )
        if (method === 'bots.channelConfigure') {
          assert.equal(params.botId, undefined)
          shared.config.enabled = params.config.enabled
          return structuredClone(shared)
        }
        assert.equal(params.botId, bot.id)
        if (method === 'bots.channelConnect') {
          lastCredentials = params.credentials
          rawChannel.connections = [
            {
              botId: bot.id,
              id: 'raw-conn',
              active: true,
              state: 'connected',
              set: ['token'],
              identity: { id: 'private-id', label: '@coder_bot' },
              fields: { token },
              owners: [{ id: 'raw-owner', label: 'Displayed', pairedAt: 1_700_000_000_000 }],
              groups: [
                {
                  chatId: 'hidden-joined',
                  title: 'Eng',
                  state: 'joined',
                  at: 100,
                  lastAt: 200,
                  ask: null,
                },
                {
                  chatId: 'hidden-chat',
                  title: 'Team',
                  state: 'asking',
                  at: 50,
                  lastAt: null,
                  ask: { senderLabel: 'Bob', text: 'Please check PR' },
                },
              ],
              pairingCode: { code: pairCode, expiresAt: clock + 60_000 },
            },
          ]
          bot.channels[key] = { enabled: true }
          bot.chats = [
            {
              id: 'chat_eng_old',
              kind: 'channel',
              sessionId: 'sess_eng_old',
              title: 'Eng Old',
              archived: false,
              createdAt: 100,
              updatedAt: 150,
              channel: { channelKey: key, chatId: 'hidden-joined', direct: false },
            },
            {
              id: 'chat_eng_latest',
              kind: 'channel',
              sessionId: 'sess_eng_latest',
              title: 'Eng',
              archived: false,
              createdAt: 180,
              updatedAt: 250,
              channel: { channelKey: key, chatId: 'hidden-joined', direct: false },
            },
          ]
          bot.channelReplies = [
            {
              id: 'reply-secret-id',
              chatId: 'hidden-joined',
              sessionId: 'sess-secret-1',
              entryId: 'ent-1',
              channelKey: key,
              chatTitle: 'Eng',
              createdAt: clock,
            },
          ]
        } else if (method === 'bots.channelTest') {
          if (fail) throw Error(token)
          return { ok: true, label: '@coder_bot' }
        } else if (method === 'bots.channelPairStart') {
          if (late) await late.promise
          return { code: pairCode, expiresAt: clock + 60_000 }
        } else if (method === 'bots.channelBind') {
          bot.channels[key] = { ...bot.channels[key], ...params.binding }
          if (params.binding.project === null) delete bot.channels[key].project
          if (params.binding.start === null) delete bot.channels[key].start
          if (params.binding.chatAccess) {
            const next = { ...(bot.channels[key].chatAccess ?? {}) }
            for (const [cid, patch] of Object.entries(params.binding.chatAccess)) {
              if (patch === null) delete next[cid]
              else next[cid] = { ...(next[cid] ?? {}), ...patch }
            }
            bot.channels[key].chatAccess = next
          }
        } else if (method === 'bots.channelOwnerUnbind') {
          assert.equal(params.ownerId, 'raw-owner')
          rawChannel.connections[0].owners = []
        } else if (method === 'bots.channelGroupAnswer') {
          const target = rawChannel.connections[0].groups.find((g) => g.chatId === params.chatId)
          assert(target)
          target.state = params.join ? 'joined' : 'declined'
        } else if (method === 'bots.channelGroupRemove') {
          rawChannel.connections[0].groups = rawChannel.connections[0].groups.filter(
            (g) => g.chatId !== params.chatId,
          )
        } else if (method === 'bots.channelGroups') {
          return {
            groups: [
              {
                chatId: 'hidden-older-group',
                title: 'Archive',
                state: 'declined',
                at: 10,
                lastAt: 10,
                ask: null,
              },
              {
                chatId: 'hidden-paged-joined',
                title: 'Ops',
                state: 'joined',
                at: 80,
                lastAt: 90,
                ask: null,
              },
            ],
            chats: [
              {
                id: 'chat_ops_1',
                kind: 'channel',
                sessionId: 'sess_ops_1',
                title: 'Ops',
                archived: false,
                createdAt: 80,
                updatedAt: 95,
                channel: { channelKey: key, chatId: 'hidden-paged-joined', direct: false },
              },
            ],
            before: null,
          }
        } else if (method === 'bots.channelDisconnect') {
          rawChannel.connections = []
          bot.channels = {}
        } else assert.fail(method)
        return structuredClone(bot)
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
      ...(operation === 'list' ? {} : { index: 0, revision: rev }),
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
      'hidden-joined',
      'hidden-older-group',
      'hidden-paged-joined',
      'private-id',
      'reply-secret-id',
      'sess-secret-1',
      projectPath,
    ])
      assert(!json.includes(privateValue), `Leaked private value: ${privateValue}`)
    if (operation !== 'groupOpenChat') {
      for (const chatSecret of ['chat_eng_latest', 'sess_eng_latest', 'chat_ops_1', 'sess_ops_1']) {
        assert(!json.includes(chatSecret), `Leaked chat target in list: ${chatSecret}`)
      }
    }
    return data
  }

  await assert.rejects(() => run('list', { botId: 'unknown' }), { code: 'operation_restricted' })
  await assert.rejects(() => run('list', { channelKey: key }), { code: 'unexpected_field' })
  const initial = await run('list')
  assert.equal(initial.channels[0].title, '电报')
  assert.equal(initial.channels[0].noun, '机器人')
  assert.equal(initial.channels[0].howToAsk, '@coder check this')
  assert.equal(initial.channels[0].fields[0].secret, true)
  assert.equal(initial.channels[2].mode, 'legacy')

  // Legacy channels reject operations.
  await assert.rejects(() => run('binding', { index: 2, value: true }), {
    code: 'operation_restricted',
  })
  await run('list')

  // Non-destructive ops do NOT accept extra confirmed field; only disconnect requires confirmed.
  await assert.rejects(() => run('connect', { confirmed: true, fields: [token] }), {
    code: 'unexpected_field',
  })
  await assert.rejects(() => run('connect', { index: 40, fields: [token] }), {
    code: 'invalid_request',
  })
  clock += 31 * 60_000
  await assert.rejects(() => run('connect', { fields: [token] }), { code: 'operation_restricted' })
  clock -= 31 * 60_000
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

  // Direct connect (no extra confirmation prompt!).
  const active = await run('connect', { fields: [token] })
  assert.equal(lastCredentials.token, token)
  assert.equal(active.channels[0].connected, true)
  assert.equal(active.channels[0].identityLabel, '@coder_bot')
  assert.equal(active.channels[0].fields[0].kept, true)
  assert.equal(active.channels[0].owners[0].name, 'Displayed')
  // Asking group sorted first; joined group reports chatCount and hasChat without leaking IDs.
  assert.equal(active.channels[0].groups[0].name, 'Team')
  assert.equal(active.channels[0].groups[0].status, 'asking')
  assert.equal(active.channels[0].groups[0].hasChat, false)
  assert.equal(active.channels[0].groups[1].name, 'Eng')
  assert.equal(active.channels[0].groups[1].status, 'joined')
  assert.equal(active.channels[0].groups[1].chatCount, 2)
  assert.equal(active.channels[0].groups[1].hasChat, true)
  assert.equal(active.channels[0].pendingReplies.length, 1)

  // groupOpenChat picks the latest open chat for joined group; rejects asking group.
  const openEng = await run('groupOpenChat', { item: 1 })
  assert.deepEqual(openEng.openTarget, {
    kind: 'channelChat',
    botId: bot.id,
    chatId: 'chat_eng_latest',
    sessionId: 'sess_eng_latest',
    title: 'Eng',
  })
  await assert.rejects(() => run('groupOpenChat', { item: 0 }), {
    code: 'operation_restricted',
  })
  await run('list')

  // Direct test, pair, replyMode, replyLength, maxLevel, project, start, scope, roles.
  const tested = await run('test')
  assert.equal(tested.testLabel, '@coder_bot')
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
  await run('replyLength', { value: 'full' })
  assert.equal(bot.channels[key].replyLength, 'full')
  await run('maxLevel', { value: 'commands' })
  assert.equal(bot.channels[key].maxLevel, 'commands')
  await run('project', { value: 0 })
  assert.equal(bot.channels[key].project.path, projectPath)
  await run('project', { value: null })
  assert.equal(bot.channels[key].project, undefined)
  await run('start', { value: 'codex' })
  assert.deepEqual(bot.channels[key].start, { agentId: 'codex' })
  await run('start', { value: null })
  assert.equal(bot.channels[key].start, undefined)
  await run('scope', { value: ['org/repo-a', 'org/repo-b'] })
  assert.deepEqual(bot.channels[key].scope, ['org/repo-a', 'org/repo-b'])
  await run('roleAccess', { value: { member: 'ask' } })
  assert.equal(bot.channels[key].access.member, 'ask')
  await run('groupAccess', { item: 1, value: { member: 'ignore' } })
  assert.equal(bot.channels[key].chatAccess['hidden-joined'].member, 'ignore')

  // Pending reply send (direct).
  const afterReply = await run('answerReply', { item: 0, value: 'send' })
  assert.equal(afterReply.channels[0].pendingReplies.length, 0)

  // Group admit / load older via bots.channelGroups / join declined / remove group clears chatAccess.
  await run('acceptGroup', { item: 0 })
  assert.equal(
    rawChannel.connections[0].groups.find((g) => g.chatId === 'hidden-chat').state,
    'joined',
  )
  const moreGroups = await run('channelGroups')
  assert.equal(moreGroups.channels[0].groups.length, 4)
  assert.equal(moreGroups.channels[0].groups[0].name, 'Eng')
  assert.equal(moreGroups.channels[0].groups[1].name, 'Ops')
  assert.equal(moreGroups.channels[0].groups[1].hasChat, true)
  assert.equal(moreGroups.channels[0].groups[2].name, 'Team')
  assert.equal(moreGroups.channels[0].groups[3].name, 'Archive')
  assert.equal(moreGroups.channels[0].groups[3].status, 'declined')
  const openOps = await run('groupOpenChat', { item: 1 })
  assert.deepEqual(openOps.openTarget, {
    kind: 'channelChat',
    botId: bot.id,
    chatId: 'chat_ops_1',
    sessionId: 'sess_ops_1',
    title: 'Ops',
  })
  await run('removeGroup', { item: 0 })
  assert.equal(bot.channels[key].chatAccess['hidden-joined'], undefined)

  // Grant hold confirm on channel.
  bot.grantHolds = [{ kind: 'channel', channelKey: key, was: 'commands' }]
  const held = await run('list')
  assert.equal(held.channels[0].grantHeld, true)
  const unheld = await run('confirmGrant')
  assert.equal(unheld.channels[0].grantHeld, false)

  // Unbind owner & shared channel toggle (direct).
  await run('removeOwner', { item: 0 })
  assert.deepEqual(rawChannel.connections[0].owners, [])
  await run('shared', { index: 1, value: true })
  assert.equal(shared.config.enabled, true)

  // Private bot locks groups & shared apps.
  bot.collab.private = true
  await run('list')
  await assert.rejects(() => run('replyMode', { value: 'auto' }), { code: 'operation_restricted' })
  await run('list')
  await assert.rejects(() => run('shared', { index: 1, value: true }), {
    code: 'operation_restricted',
  })
  bot.collab.private = false
  await run('list')

  // Disconnect REQUIRES confirmed: true (matches upstream AlertDialog).
  await assert.rejects(() => run('disconnect', { confirmed: false }), {
    code: 'operation_restricted',
  })
  assert.equal((await run('disconnect', { confirmed: true })).channels[0].connected, false)

  // Re-connect, test known() revocation, pairing cancellation, and close().
  await run('connect', { fields: [token] })
  ready = false
  await assert.rejects(() => run('disconnect', { confirmed: true }), {
    code: 'operation_restricted',
  })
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

export async function verifyMultiChannelClosedLoop({ BotChannelSettings }) {
  const tgToken = '9999999:TG_SYNTHETIC_SECRET_TOKEN_1234567890'
  const matrixSecret = 'syt_SYNTHETIC_MATRIX_SECRET_9876543210'
  const querySecret = 'hidden_url_query_secret_value_abc'
  const basicPass = 'hidden_basic_auth_pass_xyz'
  const matrixRawUrl = `https://svc:${basicPass}@matrix.example.test/api/v1?access_token=${querySecret}#frag`
  const tgKey = 'plugin:telegram-plugin:telegram'
  const matrixKey = 'plugin:matrix-plugin:matrix'
  const pairCode = '482917'

  const rpcOrder = []
  let tgTestOutcome = { ok: true, label: '@tg_synth_bot' }
  let copiedText = null
  let clock = 1_700_000_000_000

  const bot = {
    id: 'bot-synth-multi',
    name: 'Synth Bot',
    handle: 'synth',
    collab: { private: false },
    projects: [],
    channels: {},
    chats: [],
    channelReplies: [],
  }

  const tgChannel = {
    channelKey: tgKey,
    pluginId: 'telegram-plugin',
    channelId: 'telegram',
    pluginTitle: 'Telegram',
    title: { en: 'Telegram', 'zh-CN': '电报' },
    shortLabel: 'TG',
    mode: 'connections',
    capabilities: { direct: true, group: true, pairing: true },
    state: 'off',
    missingRequiredSettings: [],
    config: { enabled: false, ownerIds: [] },
    owners: [],
    roles: [
      { id: 'owner', default: 'act', choices: ['act', 'ask'] },
      {
        id: 'member',
        title: { en: 'Group members' },
        default: 'ask',
        choices: ['act', 'ask', 'ignore'],
      },
    ],
    connection: {
      ownerIdentity: 'platform',
      fields: [{ key: 'botToken', title: 'Bot Token', type: 'secret', required: true }],
    },
    connections: [],
  }

  const matrixChannel = {
    channelKey: matrixKey,
    pluginId: 'matrix-plugin',
    channelId: 'matrix',
    pluginTitle: 'Matrix',
    title: { en: 'Matrix', 'zh-CN': 'Matrix' },
    shortLabel: 'MX',
    mode: 'connections',
    capabilities: { direct: true, group: false, pairing: true },
    state: 'off',
    missingRequiredSettings: [],
    config: { enabled: false, ownerIds: [] },
    owners: [],
    roles: [
      { id: 'owner', default: 'act', choices: ['act', 'ask'] },
      {
        id: 'stranger',
        title: { en: 'Other users' },
        default: 'ignore',
        choices: ['ask', 'ignore'],
      },
    ],
    connection: {
      fields: [
        { key: 'homeserver', title: 'Homeserver', type: 'url', required: true },
        { key: 'accessToken', title: 'Access Token', type: 'secret', required: true },
        {
          key: 'mode',
          title: 'Sync mode',
          type: 'select',
          required: false,
          default: 'poll',
          options: [
            { value: 'poll', title: 'Long poll' },
            { value: 'push', title: 'Push' },
          ],
        },
      ],
    },
    connections: [],
  }

  const savedCreds = {}
  const ctx = {
    locale: () => 'en',
    port: {
      async request(method, params) {
        if (method === 'bots.get') return structuredClone(bot)
        if (method === 'bots.channelsList') return structuredClone([tgChannel, matrixChannel])
        rpcOrder.push(method)
        if (method === 'bots.channelBind') {
          const prev = bot.channels[params.channelKey] ?? {}
          const next = { ...prev, ...params.binding }
          if (params.binding.chatAccess) {
            const chats = { ...(prev.chatAccess ?? {}) }
            for (const [cid, patch] of Object.entries(params.binding.chatAccess)) {
              if (patch === null) delete chats[cid]
              else chats[cid] = { ...(chats[cid] ?? {}), ...patch }
            }
            next.chatAccess = chats
          }
          bot.channels[params.channelKey] = next
          return structuredClone(bot)
        }
        if (method === 'bots.channelConnect') {
          savedCreds[params.channelKey] = params.credentials
          if (params.channelKey === tgKey) {
            tgChannel.connections = [
              {
                connectionId: 'conn-tg-1',
                botId: bot.id,
                state: 'connected',
                conflict: false,
                identity: { id: 'tg-raw-1', label: '@tg_synth_bot' },
                set: ['botToken'],
                fields: {},
                owners: [{ id: 'tg-owner-raw', label: 'Alice', pairedAt: clock }],
                groups: [
                  {
                    chatId: 'tg-grp-1',
                    title: 'Dev Room',
                    state: 'joined',
                    at: clock,
                    lastAt: clock,
                  },
                ],
                pairingCode: { expiresAt: clock + 300_000 },
              },
            ]
            bot.channels[tgKey] = { enabled: true, ...(bot.channels[tgKey] ?? {}) }
          } else if (params.channelKey === matrixKey) {
            matrixChannel.connections = [
              {
                connectionId: 'conn-mx-1',
                botId: bot.id,
                state: 'connected',
                conflict: false,
                identity: { id: 'mx-raw-1', label: '@synth:example.test' },
                set: ['homeserver', 'accessToken', 'mode'],
                fields: {
                  homeserver: params.credentials.homeserver,
                  mode: params.credentials.mode ?? 'poll',
                },
                owners: [],
                groups: [],
              },
            ]
            bot.channels[matrixKey] = { enabled: true, ...(bot.channels[matrixKey] ?? {}) }
          }
          return structuredClone(bot)
        }
        if (method === 'bots.channelTest') {
          if (params.channelKey === tgKey) {
            tgChannel.connections[0].conflict = Boolean(tgTestOutcome.conflict)
            tgChannel.connections[0].state = tgTestOutcome.ok ? 'connected' : 'error'
            return tgTestOutcome
          }
          return { ok: true, label: '@synth:example.test' }
        }
        if (method === 'bots.channelPairStart') {
          return { code: pairCode, expiresAt: clock + 300_000 }
        }
        if (method === 'bots.channelDisconnect') {
          if (params.channelKey === tgKey) tgChannel.connections = []
          if (params.channelKey === matrixKey) matrixChannel.connections = []
          delete bot.channels[params.channelKey]
          return structuredClone(bot)
        }
        assert.fail(`unexpected RPC: ${method}`)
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
    const wire = JSON.stringify(data)
    for (const secret of [
      tgToken,
      matrixSecret,
      querySecret,
      basicPass,
      pairCode,
      tgKey,
      matrixKey,
      'tg-owner-raw',
      'tg-grp-1',
    ]) {
      assert(!wire.includes(secret), `leaked secret/internal id: ${secret}`)
    }
    return data
  }

  const initial = await run('list')
  assert.equal(initial.channels.length, 2)
  assert.equal(initial.channels[0].fields[0].url, false)
  assert.equal(initial.channels[1].fields[0].url, true)

  // 1. Telegram first-time connect with initial role access & start agent binds BEFORE connecting.
  rpcOrder.length = 0
  const tgConnected = await run('connect', {
    index: 0,
    fields: [tgToken],
    access: { owner: 'act', member: 'ignore' },
    start: 'codex',
  })
  assert.deepEqual(rpcOrder, ['bots.channelBind', 'bots.channelConnect'])
  assert.equal(savedCreds[tgKey].botToken, tgToken)
  assert.equal(bot.channels[tgKey].access.member, 'ignore')
  assert.deepEqual(bot.channels[tgKey].start, { agentId: 'codex' })
  assert.equal(tgConnected.channels[0].connected, true)
  assert.equal(tgConnected.channels[0].pairingExpiresAt, clock + 300_000)

  // Already-connected channel rejects initial access/start on subsequent credential update.
  await assert.rejects(() => run('connect', { index: 0, fields: [tgToken], start: 'codex' }), {
    code: 'operation_restricted',
  })
  await run('list')

  // 2. Telegram test distinguishes ok, poller conflict, and failed cleanly without revision-conflict confusion.
  const testOk = await run('test', { index: 0 })
  assert.equal(testOk.testResult, 'ok')
  assert.equal(testOk.testLabel, '@tg_synth_bot')

  tgTestOutcome = { ok: false, conflict: true }
  const testConflict = await run('test', { index: 0 })
  assert.equal(testConflict.testResult, 'conflict')
  assert.equal(testConflict.channels[0].conflict, true)
  assert.equal(testConflict.channels[0].state, 'error')

  tgTestOutcome = { ok: false, conflict: false }
  const testFailed = await run('test', { index: 0 })
  assert.equal(testFailed.testResult, 'failed')
  assert.equal(testFailed.channels[0].conflict, false)

  // 3. Telegram pairing copies /pair code on host, never on wire; group access override + reset to defaults.
  await run('pair', { index: 0 })
  assert.equal(copiedText, `/pair ${pairCode}`)
  await run('groupAccess', { index: 0, item: 0, value: { member: 'act' } })
  assert.equal(bot.channels[tgKey].chatAccess['tg-grp-1'].member, 'act')
  await run('groupAccess', { index: 0, item: 0, value: null })
  assert.equal(bot.channels[tgKey].chatAccess['tg-grp-1'], undefined)

  // 4. Disable channel directly (no confirmation), then disconnect (requires confirmed: true).
  await run('binding', { index: 0, value: false })
  assert.equal(bot.channels[tgKey].enabled, false)
  await assert.rejects(() => run('disconnect', { index: 0, confirmed: false }), {
    code: 'operation_restricted',
  })
  const tgDisconnected = await run('disconnect', { index: 0, confirmed: true })
  assert.equal(tgDisconnected.channels[0].connected, false)

  // 5. Matrix URL field validation & sanitized non-secret display + direct-only replyMode.
  await assert.rejects(
    () => run('connect', { index: 1, fields: ['javascript:alert(1)', matrixSecret, 0] }),
    { code: 'invalid_request' },
  )
  await run('list')
  await assert.rejects(
    () => run('connect', { index: 1, fields: ['ftp://matrix.example.test', matrixSecret, 0] }),
    { code: 'invalid_request' },
  )
  await run('list')

  const mxConnected = await run('connect', {
    index: 1,
    fields: [matrixRawUrl, matrixSecret, 1],
    access: { owner: 'act', stranger: 'ask' },
  })
  assert.equal(savedCreds[matrixKey].homeserver, matrixRawUrl)
  assert.equal(savedCreds[matrixKey].mode, 'push')
  assert.equal(mxConnected.channels[1].fields[0].url, true)
  assert.equal(mxConnected.channels[1].fields[0].value, 'https://matrix.example.test/api/v1')
  assert.equal(mxConnected.channels[1].group, false)

  // Direct-only channel with roles supports replyMode, rejects group-only replyLength.
  await run('replyMode', { index: 1, value: 'auto' })
  assert.equal(bot.channels[matrixKey].replyMode, 'auto')
  await assert.rejects(() => run('replyLength', { index: 1, value: 'full' }), {
    code: 'operation_restricted',
  })
  await run('list')

  // Private bot locks replyMode on direct-only channel too.
  bot.collab.private = true
  await run('list')
  await assert.rejects(() => run('replyMode', { index: 1, value: 'kettu_only' }), {
    code: 'operation_restricted',
  })
  service.close()
}

export async function verifyPendingReplyReviewAndReceipts({ BotChannelSettings }) {
  const secretToken = '9999888:SUPER_SECRET_BOT_TOKEN_DO_NOT_LEAK_XYZ'
  const tgKey = 'plugin:telegram-plugin:telegram'
  const directKey = 'plugin:shared-app:desk'
  const clock = 1_700_000_500_000

  const bot = {
    id: 'bot-reply-review',
    name: 'Review Bot',
    handle: 'reviewer',
    collab: { private: false },
    projects: [],
    channels: {
      [tgKey]: { enabled: true, replyMode: 'review_first', replyLength: 'summary' },
      [directKey]: { enabled: true, replyMode: 'review_first' },
    },
    chats: [],
    channelReplies: [
      {
        id: 'reply_secret_id_1',
        chatId: 'chat_group_hidden_1',
        sessionId: 'sess_group_hidden_1',
        entryId: 'entry_hidden_1',
        channelKey: tgKey,
        chatTitle: 'Release Squad',
        createdAt: clock,
      },
      {
        id: 'reply_secret_id_2',
        chatId: 'chat_direct_hidden_2',
        sessionId: 'sess_direct_hidden_2',
        entryId: 'entry_hidden_2',
        channelKey: directKey,
        chatTitle: 'Support Desk',
        createdAt: clock - 5_000,
      },
    ],
  }

  const entries = new Map([
    [
      'sess_group_hidden_1::entry_hidden_1',
      {
        kind: 'bot_channel_reply',
        id: 'entry_hidden_1',
        botId: bot.id,
        replyId: 'reply_secret_id_1',
        channelKey: tgKey,
        channelTitle: 'Telegram',
        chatTitle: 'Release Squad',
        sendAs: '@release_bot',
        ask: { senderLabel: 'Bob', text: 'Did the nightly build pass?' },
        body: 'Nightly build #42 passed.\n- 128 tests green\n- Ready to tag',
        files: [{ name: 'summary.txt', size: 1536 }],
        state: 'waiting',
        tookMs: 4200,
        after: null,
      },
    ],
    [
      'sess_direct_hidden_2::entry_hidden_2',
      {
        kind: 'bot_channel_reply',
        id: 'entry_hidden_2',
        botId: bot.id,
        replyId: 'reply_secret_id_2',
        channelKey: directKey,
        channelTitle: 'Helpdesk',
        chatTitle: 'Support Desk',
        sendAs: 'Helpdesk Bot',
        ask: null,
        body: 'Ticket resolved in PR #99.',
        state: 'waiting',
        report: true,
        after: null,
      },
    ],
  ])

  const channels = [
    {
      channelKey: tgKey,
      pluginId: 'telegram-plugin',
      channelId: 'telegram',
      pluginTitle: 'Telegram',
      title: { en: 'Telegram' },
      shortLabel: 'TG',
      mode: 'connections',
      capabilities: { direct: true, group: true, pairing: true },
      state: 'connected',
      missingRequiredSettings: [],
      config: { enabled: false, ownerIds: [] },
      owners: [],
      connection: {
        fields: [{ key: 'token', title: 'Token', type: 'secret', required: true }],
      },
      connections: [
        {
          connectionId: 'conn-1',
          botId: bot.id,
          state: 'connected',
          conflict: false,
          identity: { id: 'tg-id', label: '@release_bot' },
          set: ['token'],
          fields: {},
          owners: [],
          groups: [],
        },
      ],
    },
    {
      channelKey: directKey,
      pluginId: 'shared-app',
      channelId: 'desk',
      pluginTitle: 'Helpdesk',
      title: { en: 'Helpdesk' },
      shortLabel: 'HD',
      mode: 'shared',
      capabilities: { direct: true, group: false, pairing: false },
      state: 'connected',
      missingRequiredSettings: [],
      config: { enabled: true, ownerIds: [] },
      owners: [],
      connections: [],
    },
  ]

  let answerMode = 'ok'
  const answerCalls = []
  const ctx = {
    locale: () => 'en',
    port: {
      async request(method, params) {
        if (method === 'bots.get') return structuredClone(bot)
        if (method === 'bots.channelsList') return structuredClone(channels)
        if (method === 'sessions.entry') {
          const hit = entries.get(`${params.sessionId}::${params.entryId}`)
          if (!hit) throw Object.assign(new Error('not found'), { code: 'not_found' })
          return structuredClone(hit)
        }
        if (method === 'bots.channelReplyAnswer') {
          answerCalls.push(params)
          if (answerMode === 'send_failed') {
            const entry = entries.get('sess_group_hidden_1::entry_hidden_1')
            entry.error = `Could not send reply: https://api.telegram.org/bot${secretToken}/sendMessage 403 Forbidden`
            throw Object.assign(new Error(entry.error), { code: 'agent_unavailable' })
          }
          if (answerMode === 'files_changed') {
            const entry = entries.get('sess_group_hidden_1::entry_hidden_1')
            entry.files = [{ name: 'summary.txt', size: 1536, problem: 'changed' }]
            entry.error = 'Attached files changed: summary.txt'
            throw Object.assign(new Error(entry.error), { code: 'conflict' })
          }
          if (answerMode === 'already_answered') {
            bot.channelReplies = bot.channelReplies.filter((r) => r.id !== params.replyId)
            throw Object.assign(new Error('This reply was already answered'), { code: 'conflict' })
          }
          bot.channelReplies = bot.channelReplies.filter((r) => r.id !== params.replyId)
          return structuredClone(bot)
        }
        assert.fail(`unexpected RPC: ${method}`)
      },
    },
  }

  const service = new BotChannelSettings(ctx, (id) => id === bot.id, {
    now: () => clock,
    protected: async () => true,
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
    const wire = JSON.stringify(data)
    for (const hidden of [
      secretToken,
      'reply_secret_id_1',
      'reply_secret_id_2',
      'entry_hidden_1',
      'entry_hidden_2',
      tgKey,
      directKey,
    ]) {
      assert(!wire.includes(hidden), `leaked hidden value: ${hidden}`)
    }
    if (operation !== 'replyOpenChat') {
      assert(!wire.includes('sess_group_hidden_1'))
      assert(!wire.includes('chat_group_hidden_1'))
    }
    return data
  }

  // 1. Initial list hydrates full reply body, ask, sendAs, tookMs, files, and canOpenChat.
  const listed = await run('list')
  const tgReply = listed.channels[0].pendingReplies[0]
  assert.equal(tgReply.chatTitle, 'Release Squad')
  assert.equal(tgReply.body, 'Nightly build #42 passed.\n- 128 tests green\n- Ready to tag')
  assert.equal(tgReply.askSender, 'Bob')
  assert.equal(tgReply.askText, 'Did the nightly build pass?')
  assert.equal(tgReply.sendAs, '@release_bot')
  assert.equal(tgReply.tookMs, 4200)
  assert.deepEqual(tgReply.files, [{ name: 'summary.txt', size: 1536, problem: null }])
  assert.equal(tgReply.error, '')
  assert.equal(tgReply.canOpenChat, true)

  // 2. replyOpenChat resolves the waiting reply's chat & session target.
  const opened = await run('replyOpenChat', { index: 0, item: 0 })
  assert.deepEqual(opened.openTarget, {
    kind: 'channelChat',
    botId: bot.id,
    chatId: 'chat_group_hidden_1',
    sessionId: 'sess_group_hidden_1',
    title: 'Release Squad',
  })

  // 3. Invalid edited text inputs are rejected before touching the host.
  await assert.rejects(() => run('answerReply', { index: 0, item: 0, value: 'keep', text: 'x' }), {
    code: 'invalid_request',
  })
  await run('list')
  await assert.rejects(
    () => run('answerReply', { index: 0, item: 0, value: 'send', text: '   \n  ' }),
    { code: 'invalid_request' },
  )
  await run('list')
  await assert.rejects(
    () => run('answerReply', { index: 0, item: 0, value: 'send', text: 'a'.repeat(20_001) }),
    { code: 'invalid_request' },
  )
  await run('list')
  assert.equal(answerCalls.length, 0)

  // 4. Send failure returns structured redacted error receipt and keeps reply waiting for retry.
  answerMode = 'send_failed'
  const failed = await run('answerReply', {
    index: 0,
    item: 0,
    value: 'send',
    text: 'Edited build summary',
  })
  assert.equal(failed.replyResult.outcome, 'failed')
  assert(failed.replyResult.error.includes('403 Forbidden'))
  assert(!failed.replyResult.error.includes(secretToken))
  assert.equal(failed.channels[0].pendingReplies.length, 1)
  assert(failed.channels[0].pendingReplies[0].error.includes('403 Forbidden'))

  // 5. File-changed conflict returns files_changed outcome and refreshes file problem badge.
  answerMode = 'files_changed'
  const filesChanged = await run('answerReply', {
    index: 0,
    item: 0,
    value: 'send',
    text: 'Edited build summary',
  })
  assert.equal(filesChanged.replyResult.outcome, 'files_changed')
  assert.equal(filesChanged.channels[0].pendingReplies[0].files[0].problem, 'changed')
  assert(filesChanged.channels[0].pendingReplies[0].error.includes('summary.txt'))

  // 6. Successful edited send passes exact trimmed text to bots.channelReplyAnswer.
  answerMode = 'ok'
  const sent = await run('answerReply', {
    index: 0,
    item: 0,
    value: 'send',
    text: '  Edited build summary\nReady to ship!  ',
  })
  assert.deepEqual(sent.replyResult, { outcome: 'sent', edited: true })
  assert.equal(sent.channels[0].pendingReplies.length, 0)
  assert.deepEqual(answerCalls.at(-1), {
    botId: bot.id,
    replyId: 'reply_secret_id_1',
    action: 'send',
    text: 'Edited build summary\nReady to ship!',
  })

  // 7. Non-group shared-app held reply works too, and already-answered conflict cleans up cleanly.
  assert.equal(sent.channels[1].group, false)
  assert.equal(sent.channels[1].pendingReplies.length, 1)
  assert.equal(sent.channels[1].pendingReplies[0].report, true)
  answerMode = 'already_answered'
  const already = await run('answerReply', { index: 1, item: 0, value: 'keep' })
  assert.equal(already.replyResult.outcome, 'already_answered')
  assert.equal(already.channels[1].pendingReplies.length, 0)

  // 8. Fallback to sessions.snapshot (deduplicated per sessionId) when sessions.entry is unavailable.
  bot.channelReplies = [
    {
      id: 'reply_snap_1',
      chatId: 'chat_snap_1',
      sessionId: 'sess_snap_shared',
      entryId: 'entry_snap_1',
      channelKey: tgKey,
      chatTitle: 'Fallback Group A',
      createdAt: clock + 10,
    },
    {
      id: 'reply_snap_2',
      chatId: 'chat_snap_2',
      sessionId: 'sess_snap_shared',
      entryId: 'entry_snap_2',
      channelKey: tgKey,
      chatTitle: 'Fallback Group B',
      createdAt: clock + 5,
    },
  ]
  const snapshotCalls = []
  const snapCtx = {
    locale: () => 'en',
    port: {
      async request(method, params) {
        if (method === 'bots.get') return structuredClone(bot)
        if (method === 'bots.channelsList') return structuredClone(channels)
        if (method === 'sessions.entry') {
          throw Object.assign(new Error('unknown method'), { code: 'not_found' })
        }
        if (method === 'sessions.snapshot') {
          snapshotCalls.push(params.sessionId)
          return {
            entries: [
              { kind: 'agent', id: 'other_1', markdown: 'ignored' },
              {
                kind: 'bot_channel_reply',
                id: 'entry_snap_1',
                botId: bot.id,
                replyId: 'reply_snap_1',
                channelKey: tgKey,
                channelTitle: 'Telegram',
                chatTitle: 'Fallback Group A',
                sendAs: '@release_bot',
                ask: { senderLabel: 'Carol', text: 'Status?' },
                body: 'Unpacked from snapshot entry 1.',
                state: 'waiting',
                after: null,
              },
              {
                kind: 'bot_channel_reply',
                id: 'different_entry_id',
                botId: bot.id,
                replyId: 'reply_snap_2',
                channelKey: tgKey,
                channelTitle: 'Telegram',
                chatTitle: 'Fallback Group B',
                sendAs: null,
                ask: null,
                body: 'Matched by replyId from snapshot.',
                state: 'waiting',
                after: null,
              },
            ],
          }
        }
        assert.fail(`unexpected RPC: ${method}`)
      },
    },
  }
  const snapService = new BotChannelSettings(snapCtx, (id) => id === bot.id, {
    now: () => clock,
    protected: async () => true,
  })
  const snapListed = await snapService.handle({
    action: 'channelSettings',
    operation: 'list',
    botId: bot.id,
  })
  assert.deepEqual(snapshotCalls, ['sess_snap_shared'])
  assert.equal(snapListed.channels[0].pendingReplies.length, 2)
  assert.equal(snapListed.channels[0].pendingReplies[0].body, 'Unpacked from snapshot entry 1.')
  assert.equal(snapListed.channels[0].pendingReplies[0].askSender, 'Carol')
  assert.equal(snapListed.channels[0].pendingReplies[1].body, 'Matched by replyId from snapshot.')
  const snapWire = JSON.stringify(snapListed)
  assert(!snapWire.includes('sess_snap_shared'))
  assert(!snapWire.includes('entry_snap_1'))
  assert(!snapWire.includes('reply_snap_1'))
  snapService.close()

  service.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-bot-channels.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyBotChannelSettings(module)
  await verifyMultiChannelClosedLoop(module)
  await verifyPendingReplyReviewAndReceipts(module)
  await verifyBotWebhooks(module)
  console.log('Bot channel and webhook settings checks passed.')
}
