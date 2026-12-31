// Per-Bot channel connections: each Bot's own bot or app routes only to that Bot, pairing codes
// are per connection and expire or wear out, Telegram owners are known on every bot, a bot used
// by one Bot is refused for another, and historical channel data loads safely.

import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { DEFAULT_BOT_LIMITS, type Bot, type BotChat } from '@shared/bots'
import {
  BOT_CHANNEL_SEND_BOT_MAX,
  BOT_CHANNEL_SEND_BOT_WINDOW_MS,
  BOT_CHANNEL_SEND_TARGET_MAX,
  BOT_CHANNEL_SEND_TARGET_WINDOW_MS,
  BotChannelManager,
  PAIRING_TRIES,
  PAIRING_TTL_MS,
} from './manager'
import type { ChannelCommandPlace } from './inbound-fields'
import {
  BOT_CHANNEL_EVENTS,
  type BotChannelDecl,
  type BotChannelDefinition,
  type BotChannelEvent,
  type BotChannelField,
  type ChannelHookReply,
  type ChannelInboundMessage,
} from './types'

const TG_KEY = 'plugin:telegram:telegram'
const FS_KEY = 'plugin:feishu:feishu'

const tokenField: BotChannelField = {
  key: 'botToken',
  type: 'secret',
  title: 'Bot token',
  required: true,
}

function makeBot(id: string, handle: string, overrides: Partial<Bot> = {}): Bot {
  return {
    id,
    name: handle.toUpperCase(),
    handle,
    description: '',
    avatar: { kind: 'preset', preset: 'fox', palette: 'fox' },
    agentId: 'fake-agent',
    model: null,
    effort: null,
    grants: [{ kind: 'computer', hostId: null, level: 'commands' }],
    limits: { ...DEFAULT_BOT_LIMITS },
    paused: false,
    mainSessionId: null,
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  }
}

function channel(channelKey: string, decl: BotChannelDecl): BotChannelDefinition {
  return {
    channelKey,
    title: decl.id,
    channel: decl,
  }
}

const telegram = channel(TG_KEY, {
  id: 'telegram',
  title: { en: 'Telegram' },
  shortLabel: 'TG',
  capabilities: { direct: true, group: true, pairing: true },
  connection: { fields: [tokenField], ownerIdentity: 'platform' },
})

const feishu = channel(FS_KEY, {
  id: 'feishu',
  title: { en: 'Feishu' },
  shortLabel: 'FS',
  capabilities: { direct: true, group: true, pairing: true },
  connection: {
    fields: [
      { key: 'appId', type: 'string', title: 'App ID', required: true },
      { key: 'appSecret', type: 'secret', title: 'App Secret', required: true },
    ],
    ownerIdentity: 'connection',
  },
})

interface Delivered {
  channelKey: string
  event: BotChannelEvent
  payload: Record<string, unknown>
}

describe('Per-Bot channel connections', () => {
  let tmpDir = ''
  let now = 1_000_000
  let installed: BotChannelDefinition[]
  let bots: Bot[]
  let delivered: Delivered[]
  let inbound: ChannelInboundMessage[]
  let stops: ChannelCommandPlace[]
  let store: Map<string, Readonly<Record<string, string>>>
  let keysLoaded: boolean
  let logs: { level: string; message: string }[]
  let onAuthorizedImpl: (
    msg: ChannelInboundMessage,
  ) => Promise<{ accepted: boolean; reply?: string; reason?: string }>
  let onDeliverReplyImpl: ((payload: Record<string, unknown>) => Promise<void>) | null
  let onProactiveSendImpl:
    ((channelKey: string, payload: Record<string, unknown>) => Promise<ChannelHookReply>) | null
  let onTestHookImpl:
    | ((
        channelKey: string,
        payload: Record<string, unknown>,
        runDefault: () => unknown[],
      ) => Promise<unknown[]>)
    | null
  let onCredentialsSetImpl:
    | ((
        id: string,
        values: Readonly<Record<string, string>> | null,
        apply: () => void,
      ) => Promise<void>)
    | null
  let proactiveSends: { channelKey: string; payload: Record<string, unknown> }[]
  let manager: BotChannelManager

  /** The identity the fake channel reports for a token or app id. */
  const identityOf = (values: Record<string, string>) =>
    values.botToken
      ? { id: values.botToken.split(':')[0]!, label: `@bot_${values.botToken.split(':')[0]}` }
      : { id: values.appId!, label: `App ${values.appId}` }

  function makeManager(): BotChannelManager {
    const m: BotChannelManager = new BotChannelManager({
      userDataPath: tmpDir,
      locale: () => 'en',
      bots: () => bots,
      botById: (id) => bots.find((b) => b.id === id),
      transport: {
        channels: () => installed,
        deliver: async (channelKey, event, payload) => {
          const rec = payload as Record<string, unknown>
          if (event === BOT_CHANNEL_EVENTS.reply && onDeliverReplyImpl) {
            await onDeliverReplyImpl(rec)
          }
          delivered.push({ channelKey, event, payload: rec })
        },
        hook: async (channelKey, event, payload) => {
          if (event === BOT_CHANNEL_EVENTS.send) {
            const rec = payload as Record<string, unknown>
            proactiveSends.push({ channelKey, payload: rec })
            if (onProactiveSendImpl) {
              return (await onProactiveSendImpl(channelKey, rec)).answers
            }
            return []
          }
          const p = payload as {
            channel: string
            connection?: { id: string }
            credentials?: Record<string, string>
          }
          if (!p.connection) return [{ ok: true, label: 'shared' }]
          const runDefault = () => [{ ok: true, identity: identityOf(p.credentials ?? {}) }]
          if (onTestHookImpl) {
            return onTestHookImpl(channelKey, payload as Record<string, unknown>, runDefault)
          }
          return runDefault()
        },
        hookReply: async (channelKey, event, payload) => {
          if (event === BOT_CHANNEL_EVENTS.send) {
            const rec = payload as Record<string, unknown>
            proactiveSends.push({ channelKey, payload: rec })
            if (onProactiveSendImpl) {
              return onProactiveSendImpl(channelKey, rec)
            }
            return { answers: [], errors: [] }
          }
          const p = payload as {
            channel: string
            connection?: { id: string }
            credentials?: Record<string, string>
          }
          if (!p.connection) return { answers: [{ ok: true, label: 'shared' }], errors: [] }
          return { answers: [{ ok: true, identity: identityOf(p.credentials ?? {}) }], errors: [] }
        },
      },
      credentials: {
        loaded: () => keysLoaded,
        get: (id) => store.get(id) ?? null,
        set: async (id, values) => {
          const apply = () => {
            if (values) store.set(id, values)
            else store.delete(id)
          }
          if (onCredentialsSetImpl) {
            await onCredentialsSetImpl(id, values, apply)
            return
          }
          apply()
        },
      },
      onAuthorizedMessage: (msg) => onAuthorizedImpl(msg),
      onStatusCommand: (botId) => `status:${botId}`,
      onStopCommand: async (botId, where) => {
        stops.push(where)
        return `stopped:${botId}`
      },
      onChannelsChanged: () => {},
      log: (level, message) => {
        logs.push({ level, message })
      },
      now: () => now,
    })
    return m
  }

  const on = { enabled: true }

  beforeEach(async () => {
    tmpDir = await mkdtemp(path.join(os.tmpdir(), 'kettu-channel-connections-'))
    now = 1_000_000
    installed = [telegram, feishu]
    bots = [
      makeBot('bot-dev', 'dev', { channels: { [TG_KEY]: on, [FS_KEY]: on } }),
      makeBot('bot-life', 'life', { channels: { [TG_KEY]: on, [FS_KEY]: on } }),
    ]
    delivered = []
    inbound = []
    stops = []
    store = new Map()
    keysLoaded = true
    logs = []
    onDeliverReplyImpl = null
    onProactiveSendImpl = null
    onTestHookImpl = null
    onCredentialsSetImpl = null
    proactiveSends = []
    onAuthorizedImpl = async (msg) => {
      inbound.push(msg)
      return { accepted: true }
    }
    manager = makeManager()
    await manager.load()
  })

  afterEach(async () => {
    await manager.dispose()
    await rm(tmpDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 })
  })

  const connectionOf = (key: string, botId: string) =>
    manager
      .listChannels()
      .find((c) => c.channelKey === key)
      ?.connections?.find((c) => c.botId === botId)

  const message = (connection: string, over: Record<string, unknown>) => ({
    connection,
    chatId: 'dm-1',
    senderId: 'tg-user-7',
    senderLabel: 'Wang',
    isDirect: true,
    ...over,
  })

  async function pairOwner(botId: string, key = TG_KEY) {
    const conn = connectionOf(key, botId)!
    const { code } = manager.startPairing(key, botId)
    return manager.receiveInbound(key, {
      ...message(conn.id, {}),
      dedupId: `pair-${code}`,
      text: `/pair ${code}`,
    })
  }

  it('starts one connection per Bot and routes a message to the Bot whose bot received it', async () => {
    const devId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
    const lifeId = await manager.connect('bot-life', TG_KEY, { botToken: '222:bbb' })
    expect(store.get(devId)).toEqual({ botToken: '111:aaa' })
    const starts = delivered.filter((e) => e.event === BOT_CHANNEL_EVENTS.start)
    expect(starts.map((e) => (e.payload.connection as { id: string }).id).sort()).toEqual(
      [devId, lifeId].sort(),
    )
    expect(connectionOf(TG_KEY, 'bot-dev')?.identity).toEqual({ id: '111', label: '@bot_111' })

    await pairOwner('bot-life')
    // A handle at the start no longer picks another Bot: the connection decides.
    const res = await manager.receiveInbound(TG_KEY, {
      ...message(lifeId, {}),
      dedupId: 'm-1',
      text: '@dev fix the build',
      chatTitle: 'Telegram · Wang',
      quoted: { authorLabel: 'Li', text: 'staging is down' },
    })
    expect(res).toEqual({ accepted: true, action: 'routed', botId: 'bot-life' })
    expect(inbound[0]).toMatchObject({
      botId: 'bot-life',
      connectionId: lifeId,
      text: '@dev fix the build',
      isDirect: true,
      chatTitle: 'Telegram · Wang',
      quoted: { authorLabel: 'Li', text: 'staging is down' },
    })

    // A message naming another channel's or an unknown connection goes nowhere.
    const unknown = await manager.receiveInbound(TG_KEY, {
      ...message('bcc_unknownconnection', {}),
      dedupId: 'm-2',
      text: 'hi',
    })
    expect(unknown).toMatchObject({ accepted: false, action: 'ignored' })
    const wrongChannel = await manager.receiveInbound(FS_KEY, {
      ...message(devId, {}),
      dedupId: 'm-3',
      text: 'hi',
    })
    expect(wrongChannel).toMatchObject({ accepted: false, action: 'ignored' })
  })

  it('keeps a private Bot’s own bot for private chats and turns its groups away', async () => {
    const lifeId = await manager.connect('bot-life', TG_KEY, { botToken: '222:bbb' })
    await pairOwner('bot-life')
    let n = 0
    const send = (text: string, over: Record<string, unknown> = {}) =>
      manager.receiveInbound(TG_KEY, {
        ...message(lifeId, {}),
        dedupId: `private-${++n}`,
        messageId: `msg-${n}`,
        text,
        ...over,
      })
    const inGroup = (chatId: string) => ({ isDirect: false, chatId, chatTitle: `Group ${chatId}` })
    const replies = () =>
      delivered.filter((e) => e.event === BOT_CHANNEL_EVENTS.reply).map((e) => e.payload)
    const groupsOf = () => connectionOf(TG_KEY, 'bot-life')?.groups ?? []
    await send('look at this', inGroup('g-1'))
    await manager.answerGroup('bot-life', TG_KEY, 'g-1', true)
    const setPrivate = async (on: boolean) => {
      bots = bots.map((b) =>
        b.id !== 'bot-life'
          ? b
          : {
              ...b,
              collab: on ? { acceptHandoffs: true, private: true, exceptions: [] } : undefined,
            },
      )
      await manager.syncAll()
    }

    delivered = []
    inbound = []
    await setPrivate(true)
    expect(delivered.filter((e) => e.event === BOT_CHANNEL_EVENTS.stop)).toHaveLength(0)
    expect(connectionOf(TG_KEY, 'bot-life')?.active).toBe(true)

    // The owner's private chat takes work as before, and pairing there still works.
    expect(await send('add the dinner receipt')).toEqual({
      accepted: true,
      action: 'routed',
      botId: 'bot-life',
    })
    const { code } = manager.startPairing(TG_KEY, 'bot-life')
    expect(
      await send(`/pair ${code}`, { senderId: 'tg-user-8', senderLabel: 'Li', chatId: 'dm-2' }),
    ).toMatchObject({ accepted: true, action: 'paired' })
    // Someone not paired is still refused in a private chat.
    expect(await send('hi', { senderId: 'tg-user-9', chatId: 'dm-3' })).toMatchObject({
      accepted: false,
      reason: 'The sender gets no answer',
    })

    // A group it joined and a new one each hear that it only takes private chats, and nothing asks.
    const before = replies().length
    const joinedAt = groupsOf().find((g) => g.chatId === 'g-1')?.lastAt
    expect(await send('look again', inGroup('g-1'))).toMatchObject({
      accepted: false,
      action: 'ignored',
      reason: 'Bot only takes private chats',
    })
    expect(await send('hello', inGroup('g-2'))).toMatchObject({ accepted: false })
    expect(await send('/status', inGroup('g-1'))).toMatchObject({ accepted: false })
    expect(replies().slice(before)).toEqual([
      expect.objectContaining({
        chatId: 'g-1',
        payload: expect.objectContaining({ body: 'LIFE only takes private chats.' }),
      }),
      expect.objectContaining({
        chatId: 'g-2',
        payload: expect.objectContaining({ body: 'LIFE only takes private chats.' }),
      }),
      expect.objectContaining({
        chatId: 'g-1',
        payload: expect.objectContaining({ body: 'LIFE only takes private chats.' }),
      }),
    ])
    expect(inbound.map((m) => m.text)).toEqual(['add the dinner receipt'])
    expect(groupsOf().map((g) => [g.chatId, g.state])).toEqual([['g-1', 'joined']])
    expect(groupsOf()[0]?.lastAt).toBe(joinedAt)
    expect(manager.askingGroups('bot-life')).toBe(0)

    await setPrivate(false)
    expect(await send('back again', inGroup('g-1'))).toEqual({
      accepted: true,
      action: 'routed',
      botId: 'bot-life',
    })
  })

  it('refuses a bot another Bot already uses and names that Bot', async () => {
    await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
    await expect(
      manager.connect('bot-life', TG_KEY, { botToken: '111:other' }),
    ).rejects.toMatchObject({
      code: 'duplicate',
      message: expect.stringContaining('DEV'),
    })
    expect(connectionOf(TG_KEY, 'bot-life')).toBeUndefined()
    // The same Bot may connect the same bot again, as when its token is replaced.
    await expect(manager.connect('bot-dev', TG_KEY, { botToken: '111:new' })).resolves.toMatch(
      /^bcc_/,
    )
  })

  it('takes a pairing code once, voids it after five wrong tries and after five minutes', async () => {
    const id = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
    const send = (dedupId: string, text: string, over: Record<string, unknown> = {}) =>
      manager.receiveInbound(TG_KEY, { ...message(id, over), dedupId, text })

    const { code } = manager.startPairing(TG_KEY, 'bot-dev')
    const wrong = code === '123456' ? '654321' : '123456'
    for (let i = 0; i < PAIRING_TRIES - 1; i++) {
      expect(await send(`w-${i}`, `/pair ${wrong}`)).toMatchObject({
        action: 'command',
        accepted: false,
      })
      expect(connectionOf(TG_KEY, 'bot-dev')?.pairingCode?.code).toBe(code)
    }
    await send('w-last', `/pair ${wrong}`)
    expect(connectionOf(TG_KEY, 'bot-dev')?.pairingCode).toBeNull()
    expect(await send('right-after-void', `/pair ${code}`)).toMatchObject({ accepted: false })

    // A code from a group is never taken.
    const next = manager.startPairing(TG_KEY, 'bot-dev')
    expect(
      await send('g-1', `/pair ${next.code}`, { isDirect: false, chatId: 'group-1' }),
    ).toMatchObject({
      accepted: false,
    })
    now += PAIRING_TTL_MS + 1
    expect(await send('late', `/pair ${next.code}`)).toMatchObject({ accepted: false })

    const fresh = manager.startPairing(TG_KEY, 'bot-dev')
    expect(await send('ok', `/pair ${fresh.code}`)).toEqual({
      accepted: true,
      action: 'paired',
      botId: 'bot-dev',
    })
    expect(await send('again', `/pair ${fresh.code}`)).toMatchObject({ accepted: false })
    expect(connectionOf(TG_KEY, 'bot-dev')?.owners.map((o) => o.id)).toEqual(['tg-user-7'])
  })

  it("knows a Telegram owner on the user's other bots, but pairs each Feishu app on its own", async () => {
    const devTg = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
    const lifeTg = await manager.connect('bot-life', TG_KEY, { botToken: '222:bbb' })
    await pairOwner('bot-dev')
    const onLife = await manager.receiveInbound(TG_KEY, {
      ...message(lifeTg, {}),
      dedupId: 'tg-life-1',
      text: 'book a table',
    })
    expect(onLife).toEqual({ accepted: true, action: 'routed', botId: 'bot-life' })
    expect(connectionOf(TG_KEY, 'bot-life')?.owners.map((o) => o.id)).toEqual(['tg-user-7'])

    // Unbinding a platform owner unbinds it from every bot.
    await manager.unbindOwner('bot-life', TG_KEY, 'tg-user-7')
    const afterUnbind = await manager.receiveInbound(TG_KEY, {
      ...message(devTg, {}),
      dedupId: 'tg-dev-2',
      text: 'hello',
    })
    expect(afterUnbind).toMatchObject({ accepted: false, reason: 'The sender gets no answer' })

    const devFs = await manager.connect('bot-dev', FS_KEY, { appId: 'cli_dev', appSecret: 's1' })
    const lifeFs = await manager.connect('bot-life', FS_KEY, { appId: 'cli_life', appSecret: 's2' })
    await pairOwner('bot-dev', FS_KEY)
    const fsMessage = (connection: string, dedupId: string) =>
      manager.receiveInbound(FS_KEY, {
        ...message(connection, {}),
        dedupId,
        text: 'hi',
      })
    expect(await fsMessage(devFs, 'fs-1')).toMatchObject({ accepted: true, botId: 'bot-dev' })
    expect(await fsMessage(lifeFs, 'fs-2')).toMatchObject({
      accepted: false,
      reason: 'The sender gets no answer',
    })
    // A non-secret credential shows; the secret only as set.
    expect(connectionOf(FS_KEY, 'bot-dev')).toMatchObject({
      fields: { appId: 'cli_dev' },
      set: ['appId', 'appSecret'],
    })
  })

  it('keeps kept secrets when only the other credentials change, and forgets them on disconnect', async () => {
    const id = await manager.connect('bot-dev', FS_KEY, { appId: 'cli_dev', appSecret: 's1' })
    await manager.connect('bot-dev', FS_KEY, { appId: 'cli_dev' })
    expect(store.get(id)).toEqual({ appId: 'cli_dev', appSecret: 's1' })
    await expect(manager.connect('bot-life', FS_KEY, { appId: 'cli_life' })).rejects.toMatchObject({
      code: 'invalid',
    })
    await manager.disconnect('bot-dev', FS_KEY)
    expect(store.has(id)).toBe(false)
    expect(connectionOf(FS_KEY, 'bot-dev')).toBeUndefined()
    expect(
      delivered.some(
        (e) =>
          e.event === BOT_CHANNEL_EVENTS.stop &&
          (e.payload as { connection?: string }).connection === id,
      ),
    ).toBe(true)
  })

  it('asks the owner before a group takes work, then takes the mention that asked', async () => {
    const id = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
    await pairOwner('bot-dev')
    delivered = []
    let n = 0
    const mention = (text: string, chatId = 'group-1') =>
      manager.receiveInbound(TG_KEY, {
        ...message(id, {}),
        dedupId: `g-${++n}`,
        isDirect: false,
        chatId,
        chatTitle: 'Dev group',
        messageId: `msg-${n}`,
        text,
      })
    const replies = () =>
      delivered.filter((e) => e.event === BOT_CHANNEL_EVENTS.reply).map((e) => e.payload)
    const groupOf = (chatId = 'group-1') =>
      connectionOf(TG_KEY, 'bot-dev')?.groups?.find((g) => g.chatId === chatId)

    expect(await mention('look at staging')).toMatchObject({ accepted: false, action: 'ignored' })
    expect(inbound).toHaveLength(0)
    expect(groupOf()).toMatchObject({
      title: 'Dev group',
      state: 'asking',
      ask: { senderLabel: 'Wang', text: 'look at staging' },
    })
    expect(manager.askingGroups('bot-dev')).toBe(1)
    expect(replies()).toHaveLength(1)
    expect(replies()[0]).toMatchObject({
      chatId: 'group-1',
      payload: { status: 'waiting_user', body: 'Waiting for my owner to agree in Oinas.' },
    })
    // The group is told once; a later mention waits in place of the first.
    await mention('and the logs')
    expect(replies()).toHaveLength(1)
    expect(groupOf()?.ask?.text).toBe('and the logs')

    await manager.answerGroup('bot-dev', TG_KEY, 'group-1', true)
    expect(inbound.map((m) => m.text)).toEqual(['and the logs'])
    expect(inbound[0]).toMatchObject({
      isDirect: false,
      chatTitle: 'Dev group',
      messageId: 'msg-2',
    })
    expect(groupOf()).toMatchObject({ state: 'joined', ask: null })
    expect(manager.askingGroups('bot-dev')).toBe(0)
    expect(await mention('thanks')).toMatchObject({ accepted: true, action: 'routed' })

    // A declined group is ignored without a word; taking it off asks again.
    await mention('hi', 'group-2')
    await manager.answerGroup('bot-dev', TG_KEY, 'group-2', false)
    const before = replies().length
    expect(await mention('hello?', 'group-2')).toMatchObject({ accepted: false })
    expect(replies()).toHaveLength(before)
    expect(groupOf('group-2')?.state).toBe('declined')
    await manager.removeGroup('bot-dev', TG_KEY, 'group-2')
    expect(groupOf('group-2')).toBeUndefined()
    await mention('again', 'group-2')
    expect(groupOf('group-2')?.state).toBe('asking')

    // Groups and their answers outlive a restart.
    await manager.dispose()
    manager = makeManager()
    await manager.load()
    expect(groupOf()?.state).toBe('joined')
    expect(groupOf('group-2')?.state).toBe('asking')
  })

  it('tells /stop which chat it came from', async () => {
    const id = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
    await pairOwner('bot-dev')
    const send = (dedupId: string, text: string, over: Record<string, unknown> = {}) =>
      manager.receiveInbound(TG_KEY, { ...message(id, over), dedupId, text })
    await send('dm-stop', '/stop')
    const inGroup = { isDirect: false, chatId: 'group-1', threadId: 'topic-3' }
    // A group not let in yet runs no command either.
    await send('g-stop-1', '/stop', inGroup)
    await manager.answerGroup('bot-dev', TG_KEY, 'group-1', true)
    await send('g-stop-2', '/stop', inGroup)
    expect(stops).toEqual([
      { channelKey: TG_KEY, chatId: 'dm-1', threadId: null, isDirect: true, direct: true },
      // Joining takes the held /stop too.
      {
        channelKey: TG_KEY,
        chatId: 'group-1',
        threadId: 'topic-3',
        isDirect: false,
        direct: false,
      },
      {
        channelKey: TG_KEY,
        chatId: 'group-1',
        threadId: 'topic-3',
        isDirect: false,
        direct: false,
      },
    ])
  })

  describe('historical channel state and inbound files', () => {
    it('safely loads and preserves historical v3 channel state without losing stored records', async () => {
      await manager.dispose()
      await mkdir(path.join(tmpDir, 'state'), { recursive: true })
      const historicalKey = 'plugin:p111111111111:telegram'
      await writeFile(
        path.join(tmpDir, 'state', 'bots-channels.json'),
        JSON.stringify({
          version: 3,
          configs: {
            [historicalKey]: {
              enabled: true,
              defaultBotId: 'bot-dev',
              ownerIds: ['tg-user-7'],
              allowGroupMention: true,
              allowedChatIds: ['group-1'],
            },
          },
          connections: {
            bcc_historical: {
              id: 'bcc_historical',
              botId: 'bot-dev',
              channelKey: historicalKey,
              identity: { id: '999', label: '@bot_999' },
              owners: [{ id: 'tg-user-7', label: 'Wang', pairedAt: 100 }],
              groups: {
                'group-1': {
                  title: 'Legacy Group',
                  state: 'joined',
                  at: 100,
                  lastAt: 200,
                  ask: null,
                },
              },
              createdAt: 100,
              updatedAt: 200,
            },
          },
          platformOwners: {
            [historicalKey]: [{ id: 'tg-user-7', label: 'Wang', pairedAt: 100 }],
          },
          migrated: { [historicalKey]: { at: 100, botId: 'bot-dev' } },
          dedup: {},
          ownerDmChats: {
            bcc_historical: { channelKey: historicalKey, chatId: 'dm-old' },
          },
        }),
      )
      manager = makeManager()
      await manager.load()
      // Unregistered historical channel keys are ignored on runtime sync without erasing stored data.
      expect(manager.askingGroups('bot-dev')).toBe(0)
      await manager.dispose()
      const saved = JSON.parse(
        await readFile(path.join(tmpDir, 'state', 'bots-channels.json'), 'utf8'),
      ) as {
        version: number
        connections: Record<string, { channelKey: string }>
        migrated: Record<string, { botId: string }>
      }
      expect(saved.version).toBe(3)
      expect(saved.connections.bcc_historical?.channelKey).toBe(historicalKey)
      expect(saved.migrated[historicalKey]?.botId).toBe('bot-dev')
      manager = makeManager()
      await manager.load()
    })

    it("brings inbound file attachments into the Bot's chat", async () => {
      const photo = new Uint8Array([0xff, 0xd8, 0xff, 0xe0])
      const devId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
      await pairOwner('bot-dev')

      const res = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'm-photo',
        text: '',
        files: [
          { name: 'photo.jpg', bytes: photo },
          { name: 'note.txt', base64: 'aGk=' },
        ],
      })
      expect(res).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })
      expect(inbound.at(-1)?.files).toEqual([
        { name: 'photo.jpg', bytes: photo },
        { name: 'note.txt', bytes: new Uint8Array([0x68, 0x69]) },
      ])
    })
  })

  describe('deferred 24h dedup, in-flight guard and outbound reply failure visibility', () => {
    it('does not persist 24h dedup when routing fails or throws, allowing retries to succeed', async () => {
      const devId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
      await pairOwner('bot-dev')

      // 场景 1：onAuthorizedMessage 返回未接受（如会话唤醒瞬断），不应落盘 24h 去重。
      let attempt = 0
      onAuthorizedImpl = async (msg) => {
        attempt++
        if (attempt === 1) {
          return { accepted: false, reply: 'Temporarily unreachable', reason: 'proxy ECONNRESET' }
        }
        inbound.push(msg)
        return { accepted: true, reply: 'Received' }
      }

      const first = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'retry-soft-1',
        text: 'check production',
      })
      expect(first).toEqual({
        accepted: false,
        action: 'routed',
        botId: 'bot-dev',
        reason: 'proxy ECONNRESET',
      })
      expect(inbound).toHaveLength(0)

      // 重推同一 dedupId 应能重新进入路由并成功受理。
      const second = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'retry-soft-1',
        text: 'check production',
      })
      expect(second).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })
      expect(inbound).toHaveLength(1)

      // 成功受理后再重推，才命中 24h 持久去重。
      const third = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'retry-soft-1',
        text: 'check production',
      })
      expect(third).toEqual({ accepted: false, action: 'deduped', reason: 'Duplicate delivery' })

      // 场景 2：onAuthorizedMessage 直接抛出异常时，同样不落盘去重且允许重试恢复。
      let throwOnce = true
      onAuthorizedImpl = async (msg) => {
        if (throwOnce) {
          throwOnce = false
          throw new Error('session wake crashed')
        }
        inbound.push(msg)
        return { accepted: true }
      }

      await expect(
        manager.receiveInbound(TG_KEY, {
          ...message(devId, {}),
          dedupId: 'retry-throw-1',
          text: 'run tests',
        }),
      ).rejects.toThrow('session wake crashed')

      const recovered = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'retry-throw-1',
        text: 'run tests',
      })
      expect(recovered).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })
      expect(inbound).toHaveLength(2)

      // 场景 3：明确按策略忽略的消息（如 Bot 已暂停或未配对）仍应落盘去重。
      const unpaired = await manager.receiveInbound(TG_KEY, {
        ...message(devId, { senderId: 'stranger-99' }),
        dedupId: 'policy-ignore-1',
        text: 'hello',
      })
      expect(unpaired).toMatchObject({ accepted: false, action: 'ignored' })
      const unpairedDup = await manager.receiveInbound(TG_KEY, {
        ...message(devId, { senderId: 'stranger-99' }),
        dedupId: 'policy-ignore-1',
        text: 'hello',
      })
      expect(unpairedDup).toEqual({
        accepted: false,
        action: 'deduped',
        reason: 'Duplicate delivery',
      })
    })

    it('blocks concurrent duplicate deliveries via in-flight guard and releases on failure', async () => {
      const devId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
      await pairOwner('bot-dev')

      let releaseFirst!: (res: { accepted: boolean; reason?: string }) => void
      let calls = 0
      onAuthorizedImpl = async (msg) => {
        calls++
        if (calls === 1) {
          return new Promise((resolve) => {
            releaseFirst = resolve
          })
        }
        inbound.push(msg)
        return { accepted: true }
      }

      const p1 = manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'inflight-1',
        text: 'slow wake',
      })
      // 首次请求尚在异步路由中，并发重推必须被进程内 in-flight 去重拦截。
      const concurrent = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'inflight-1',
        text: 'slow wake',
      })
      expect(concurrent).toEqual({
        accepted: false,
        action: 'deduped',
        reason: 'Duplicate delivery',
      })
      expect(calls).toBe(1)

      // 首次请求最终路由失败并释放 in-flight 锁，后续重推可以恢复成功。
      releaseFirst({ accepted: false, reason: 'wake timeout' })
      expect(await p1).toEqual({
        accepted: false,
        action: 'routed',
        botId: 'bot-dev',
        reason: 'wake timeout',
      })

      const retried = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'inflight-1',
        text: 'slow wake',
      })
      expect(retried).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })
      expect(calls).toBe(2)
      expect(inbound).toHaveLength(1)
    })

    it('logs actionable warnings and surfaces errors when outbound replies or acks fail', async () => {
      const devId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
      await pairOwner('bot-dev')
      logs = []

      // 出站插件投递遇到网络/代理断开异常。
      onDeliverReplyImpl = async () => {
        throw new Error('proxy socket hang up')
      }
      onAuthorizedImpl = async (msg) => {
        inbound.push(msg)
        return { accepted: true, reply: 'Received' }
      }

      // 路由已成功但入站 ack 发送失败：仍应落盘去重防止重复执行，同时输出明确告警。
      const routed = await manager.receiveInbound(TG_KEY, {
        ...message(devId, {}),
        dedupId: 'ack-fail-1',
        text: 'deploy',
      })
      expect(routed).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })
      expect(manager.lastReplyError(TG_KEY, 'bot-dev')).toBe('proxy socket hang up')
      expect(
        logs.some(
          (entry) =>
            entry.level === 'warn' &&
            entry.message.includes('Outbound channel reply failed') &&
            entry.message.includes('proxy socket hang up') &&
            entry.message.includes('chat=dm-1'),
        ),
      ).toBe(true)
      expect(
        logs.some(
          (entry) =>
            entry.level === 'warn' &&
            entry.message.includes('Inbound ack reply was not delivered') &&
            entry.message.includes('dedupId=ack-fail-1'),
        ),
      ).toBe(true)

      // 同一 dedupId 重推仍被去重（不会因为 ack 失败导致任务被执行两遍）。
      expect(
        await manager.receiveInbound(TG_KEY, {
          ...message(devId, {}),
          dedupId: 'ack-fail-1',
          text: 'deploy',
        }),
      ).toEqual({ accepted: false, action: 'deduped', reason: 'Duplicate delivery' })

      // 未安装通道的出站回复也不应静默吞掉，必须记录可诊断告警。
      logs = []
      const missingSent = await manager.sendReply(
        { botId: 'bot-dev', channelKey: 'plugin:missing:tg', chatId: 'chat-x' },
        { body: 'hi', status: 'done' },
      )
      expect(missingSent).toBe(false)
      expect(manager.lastReplyError('plugin:missing:tg', 'bot-dev')).toContain('not available')
      expect(
        logs.some(
          (entry) =>
            entry.level === 'warn' &&
            entry.message.includes('plugin:missing:tg') &&
            entry.message.includes('not available'),
        ),
      ).toBe(true)

      // 通道恢复后再次成功投递应清除上次失败摘要。
      onDeliverReplyImpl = null
      const okSent = await manager.sendReply(
        { botId: 'bot-dev', channelKey: TG_KEY, chatId: 'dm-1' },
        { body: 'recovered', status: 'done' },
      )
      expect(okSent).toBe(true)
      expect(manager.lastReplyError(TG_KEY, 'bot-dev')).toBeNull()
    })
  })

  describe('proactive outbound delivery (botChannel.send, allowlist, rate limits, audit) (#7500)', () => {
    async function setupPairedDevBot() {
      const devId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:aaa' })
      const { code } = manager.startPairing(TG_KEY, 'bot-dev')
      await manager.receiveInbound(TG_KEY, {
        channel: 'telegram',
        connection: devId,
        dedupId: `pair-${code}`,
        chatId: 'dm-owner',
        senderId: 'owner-1',
        senderLabel: 'Alice',
        isDirect: true,
        text: `/pair ${code}`,
      })
      // Mention in a group so it enters 'asking', then approve one group and decline another.
      await manager.receiveInbound(TG_KEY, {
        channel: 'telegram',
        connection: devId,
        dedupId: 'grp-join-1',
        chatId: 'grp-ops',
        chatTitle: 'Ops Team',
        senderId: 'owner-1',
        senderLabel: 'Alice',
        isDirect: false,
        text: 'join ops',
      })
      await manager.answerGroup('bot-dev', TG_KEY, 'grp-ops', true)

      await manager.receiveInbound(TG_KEY, {
        channel: 'telegram',
        connection: devId,
        dedupId: 'grp-ask-1',
        chatId: 'grp-asking',
        chatTitle: 'Pending Group',
        senderId: 'owner-1',
        senderLabel: 'Alice',
        isDirect: false,
        text: 'still asking',
      })

      await manager.receiveInbound(TG_KEY, {
        channel: 'telegram',
        connection: devId,
        dedupId: 'grp-dec-1',
        chatId: 'grp-declined',
        chatTitle: 'Declined Group',
        senderId: 'owner-1',
        senderLabel: 'Alice',
        isDirect: false,
        text: 'decline me',
      })
      await manager.answerGroup('bot-dev', TG_KEY, 'grp-declined', false)
      return devId
    }

    it('lists only paired owner DMs and joined groups, delivers structured botChannel.send, and enforces strict allowlist', async () => {
      const devId = await setupPairedDevBot()

      const targets = manager.listPairedTargets('bot-dev')
      expect(targets).toHaveLength(2)
      expect(targets.map((t) => ({ chatId: t.chatId, isDirect: t.isDirect }))).toEqual([
        { chatId: 'dm-owner', isDirect: true },
        { chatId: 'grp-ops', isDirect: false },
      ])

      onProactiveSendImpl = async (_pluginId, payload) => ({
        answers: [{ ok: true, messageId: payload.isDirect ? 1001 : 'grp-msg-2' }],
        errors: [],
      })

      // 1. Paired owner DM succeeds and coerces numeric platform messageId.
      const dmRes = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { title: 'Maintenance', body: 'Upgrade complete.', meta: 'v0.1.86' },
        callerSessionId: 'bot-main-1',
      })
      expect(dmRes).toMatchObject({
        ok: true,
        messageId: '1001',
        target: { chatId: 'dm-owner', isDirect: true, connectionId: devId },
      })
      expect(dmRes.auditId).toBeTruthy()
      expect(proactiveSends[0]?.payload).toEqual({
        channel: 'telegram',
        connection: devId,
        botId: 'bot-dev',
        botName: 'DEV',
        botHandle: 'dev',
        chatId: 'dm-owner',
        threadId: null,
        isDirect: true,
        payload: { title: 'Maintenance', body: 'Upgrade complete.', meta: 'v0.1.86' },
      })

      // 2. Joined group succeeds with optional forum threadId.
      const grpRes = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'grp-ops',
        threadId: 'topic-7',
        payload: { body: 'Release window starts in 10 minutes.' },
        callerSessionId: 'bot-main-1',
      })
      expect(grpRes).toMatchObject({
        ok: true,
        messageId: 'grp-msg-2',
        target: { chatId: 'grp-ops', isDirect: false, threadId: 'topic-7' },
      })

      // 3. Direct chat rejects non-null threadId.
      const badThread = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        threadId: 'topic-1',
        payload: { body: 'Should reject' },
      })
      expect(badThread).toMatchObject({ ok: false, code: 'invalid' })

      // 4. Strictly rejects unapproved asking group, declined group, and arbitrary unknown chatId.
      for (const blockedChatId of ['grp-asking', 'grp-declined', 'arbitrary-stranger-999']) {
        const blocked = await manager.sendProactive({
          botId: 'bot-dev',
          channelKey: TG_KEY,
          chatId: blockedChatId,
          payload: { body: 'Blocked push' },
        })
        expect(blocked).toMatchObject({ ok: false, code: 'target_not_allowed' })
      }
      expect(proactiveSends).toHaveLength(2)

      // 5. Removing a joined group immediately revokes proactive outbound access.
      await manager.removeGroup('bot-dev', TG_KEY, 'grp-ops')
      const afterRemove = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'grp-ops',
        payload: { body: 'After removal' },
      })
      expect(afterRemove).toMatchObject({ ok: false, code: 'target_not_allowed' })

      // 6. Unbinding the last owner clears owner DM target and blocks proactive sends.
      await manager.unbindOwner('bot-dev', TG_KEY, 'owner-1')
      expect(manager.listPairedTargets('bot-dev')).toEqual([])
      const afterUnbind = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'After unbind' },
      })
      expect(afterUnbind).toMatchObject({ ok: false, code: 'not_paired' })
    })

    it('names each paired private chat after its own owner (#8458)', async () => {
      const devId = await setupPairedDevBot()
      const { code } = manager.startPairing(TG_KEY, 'bot-dev')
      await manager.receiveInbound(TG_KEY, {
        ...message(devId, { chatId: 'dm-bob', senderId: 'owner-2', senderLabel: 'Bob' }),
        dedupId: 'pair-bob',
        text: `/pair ${code}`,
      })
      const directChat = (chatId: string): BotChat => ({
        id: `chat-${chatId}`,
        kind: 'channel',
        sessionId: null,
        title: 'Telegram',
        archived: false,
        createdAt: 1,
        updatedAt: 1,
        channel: { channelKey: TG_KEY, connectionId: devId, chatId, direct: true },
      })
      const chats = ['dm-owner', 'dm-bob', 'dm-unknown'].map(directChat)
      const directTargets = () =>
        manager
          .listPairedTargets('bot-dev', chats)
          .filter((target) => target.isDirect)
          .map(({ chatId, chatTitle, peerId }) => ({ chatId, chatTitle, peerId }))
      const expected = [
        { chatId: 'dm-bob', chatTitle: 'Bob', peerId: 'owner-2' },
        { chatId: 'dm-owner', chatTitle: 'Alice', peerId: 'owner-1' },
        // With several owners, a chat whose peer was never recorded takes nobody's name.
        { chatId: 'dm-unknown', chatTitle: null, peerId: undefined },
      ]
      expect(directTargets()).toEqual(expected)

      // Who each chat is with survives a restart, and a send reports the same person.
      await manager.dispose()
      manager = makeManager()
      await manager.load()
      expect(directTargets()).toEqual(expected)
      await manager.syncAll()
      onProactiveSendImpl = async () => ({ answers: [{ ok: true, messageId: '1' }], errors: [] })
      const sent = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-bob',
        payload: { body: 'Hello' },
        knownChats: chats,
      })
      expect(sent).toMatchObject({ ok: true, target: { chatTitle: 'Bob', peerId: 'owner-2' } })
    })

    it('says which chats take no message of its own, and guesses no thread (#10928)', async () => {
      const devId = await setupPairedDevBot()
      const [telegram, ...others] = installed
      const declare = (capabilities: object) => {
        const { channel } = telegram!
        installed = [
          {
            ...telegram!,
            channel: { ...channel, capabilities: { ...channel.capabilities, ...capabilities } },
          },
          ...others,
        ]
      }
      const thread = (id: string, over: object): BotChat => ({
        id,
        kind: 'channel',
        sessionId: null,
        title: 'Telegram',
        archived: false,
        createdAt: 1,
        updatedAt: 1,
        channel: { channelKey: TG_KEY, connectionId: devId, chatId: 'grp-ops', ...over },
      })
      const keyed = [thread('c-1', { key: 'topic:7', topicId: '7' })]
      const inGroup = (chats: BotChat[]) =>
        manager.listPairedTargets('bot-dev', chats).find((target) => !target.isDirect)

      declare({ proactiveSend: undefined })
      expect(inGroup([])).toMatchObject({ cannotSend: 'reply_only' })

      declare({ proactiveSend: true })
      expect(inGroup([])).not.toHaveProperty('cannotSend')
      expect(inGroup([thread('c-2', { topicId: '9' })])?.threadId).toBe('9')
      expect(inGroup(keyed)?.threadId).toBeNull()

      // A repository's chats are its issues, and none of them is the one to write on.
      declare({ proactiveSend: true, scopes: true })
      const onIssue = [thread('c-3', { topicId: 'o/r#1' })]
      expect(inGroup(onIssue)).toMatchObject({ threadId: null, cannotSend: 'needs_thread' })
      onProactiveSendImpl = async () => ({ answers: [{ ok: true, messageId: '1' }], errors: [] })
      await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'grp-ops',
        payload: { body: 'Hello' },
        knownChats: onIssue,
      })
      expect(proactiveSends.at(-1)?.payload).toMatchObject({ threadId: null })
    })

    it('drops the private chat of an unpaired owner and keeps the others (#8794)', async () => {
      const devId = await setupPairedDevBot()
      const pair = async (chatId: string, senderId: string, senderLabel: string) => {
        const { code } = manager.startPairing(TG_KEY, 'bot-dev')
        await manager.receiveInbound(TG_KEY, {
          ...message(devId, { chatId, senderId, senderLabel }),
          dedupId: `pair-${code}`,
          text: `/pair ${code}`,
        })
      }
      await pair('dm-bob', 'owner-2', 'Bob')
      const chats = ['dm-owner', 'dm-bob'].map((chatId): BotChat => ({
        id: `chat-${chatId}`,
        kind: 'channel',
        sessionId: null,
        title: 'Telegram',
        archived: false,
        createdAt: 1,
        updatedAt: 1,
        channel: { channelKey: TG_KEY, connectionId: devId, chatId, direct: true },
      }))
      const directIds = (knownChats: BotChat[]) =>
        manager
          .listPairedTargets('bot-dev', knownChats)
          .filter((target) => target.isDirect)
          .map((target) => target.chatId)
      const send = (chatId: string) =>
        manager.sendProactive({
          botId: 'bot-dev',
          channelKey: TG_KEY,
          chatId,
          payload: { body: 'Hello' },
          knownChats: chats,
        })
      onProactiveSendImpl = async () => ({ answers: [{ ok: true, messageId: '1' }], errors: [] })
      expect(directIds(chats)).toEqual(['dm-bob', 'dm-owner'])

      // Bob wrote last, so the latest private chat is the one that goes away.
      await manager.unbindOwner('bot-dev', TG_KEY, 'owner-2')
      expect(directIds(chats)).toEqual(['dm-owner'])
      expect(directIds([])).toEqual(['dm-owner'])
      expect(await send('dm-bob')).toMatchObject({ ok: false, code: 'not_paired' })
      expect(proactiveSends).toHaveLength(0)
      expect(await send('dm-owner')).toMatchObject({ ok: true, target: { peerId: 'owner-1' } })
      delivered = []
      expect(await manager.notifyOwnerAlert('bot-dev', 'Alert', 'Body')).toBe(true)
      expect(
        delivered
          .filter((entry) => entry.event === BOT_CHANNEL_EVENTS.reply)
          .map((entry) => (entry.payload as { chatId: string }).chatId),
      ).toEqual(['dm-owner'])

      // Unpairing everyone and pairing one of them again does not bring the other back.
      await manager.unbindOwner('bot-dev', TG_KEY, 'owner-1')
      expect(directIds(chats)).toEqual([])
      expect(await manager.notifyOwnerAlert('bot-dev', 'Alert', 'Body')).toBe(false)
      await manager.dispose()
      manager = makeManager()
      await manager.load()
      await manager.syncAll()
      await pair('dm-owner', 'owner-1', 'Alice')
      expect(directIds(chats)).toEqual(['dm-owner'])
      expect(await send('dm-bob')).toMatchObject({ ok: false, code: 'not_paired' })

      await pair('dm-bob', 'owner-2', 'Bob')
      expect(directIds(chats)).toEqual(['dm-bob', 'dm-owner'])
    })

    it('blocks groups for private Bots and blocks paused Bots while allowing private Bot owner DM', async () => {
      await setupPairedDevBot()
      onProactiveSendImpl = async () => ({
        answers: [{ ok: true, messageId: 'priv-1' }],
        errors: [],
      })

      // Mark bot-dev as private: owner DM still works, group push is blocked.
      bots = bots.map((b) =>
        b.id === 'bot-dev'
          ? { ...b, collab: { acceptHandoffs: true, private: true, exceptions: [] } }
          : b,
      )
      expect(manager.listPairedTargets('bot-dev').map((t) => t.chatId)).toEqual(['dm-owner'])
      const privDm = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'Private DM ok' },
      })
      expect(privDm).toMatchObject({ ok: true, messageId: 'priv-1' })

      const privGroup = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'grp-ops',
        payload: { body: 'Private group blocked' },
      })
      expect(privGroup).toMatchObject({ ok: false, code: 'private_bot' })

      // Mark bot-dev as paused: even owner DM is blocked.
      bots = bots.map((b) => (b.id === 'bot-dev' ? { ...b, paused: true } : b))
      const pausedRes = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'Paused blocked' },
      })
      expect(pausedRes).toMatchObject({ ok: false, code: 'paused' })
    })

    it('gracefully reports unsupported for existing channel plugins without botChannel.send and separates plugin errors', async () => {
      await setupPairedDevBot()

      // 1. Existing channel plugin with no botChannel.send listener -> empty answers & errors.
      onProactiveSendImpl = async () => ({ answers: [], errors: [] })
      const noListener = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'Hello legacy plugin' },
      })
      expect(noListener).toMatchObject({
        ok: false,
        unsupported: true,
        code: 'unsupported',
        messageId: null,
      })

      // 2. Listener returning undefined/null without error -> unsupported.
      onProactiveSendImpl = async () => ({ answers: [null], errors: [] })
      const nullAnswer = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'No-op listener' },
      })
      expect(nullAnswer).toMatchObject({ ok: false, unsupported: true, code: 'unsupported' })

      // 3. Listener explicitly returning { ok: false, code: 'unsupported' }.
      onProactiveSendImpl = async () => ({
        answers: [{ ok: false, code: 'unsupported', error: 'Platform API does not allow push' }],
        errors: [],
      })
      const explicitUnsupported = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'Explicit unsupported' },
      })
      expect(explicitUnsupported).toMatchObject({
        ok: false,
        unsupported: true,
        code: 'unsupported',
        error: 'Platform API does not allow push',
      })

      // 4. Throwing listener -> channel_error (NOT misclassified as unsupported).
      onProactiveSendImpl = async () => ({ answers: [], errors: ['Error: 502 Bad Gateway'] })
      const listenerError = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'Throws' },
      })
      expect(listenerError).toMatchObject({
        ok: false,
        code: 'channel_error',
        error: 'Error: 502 Bad Gateway',
      })
      expect(listenerError.unsupported).not.toBe(true)

      // 5. Plugin declaring capabilities.proactiveSend = false fails fast without invoking hook.
      const sendsBefore = proactiveSends.length
      installed = installed.map((item) =>
        item.channelKey === TG_KEY
          ? {
              ...item,
              channel: {
                ...item.channel,
                capabilities: { ...item.channel.capabilities, proactiveSend: false },
              },
            }
          : item,
      )
      const capDisabled = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'Disabled in manifest' },
      })
      expect(capDisabled).toMatchObject({ ok: false, unsupported: true, code: 'unsupported' })
      expect(proactiveSends).toHaveLength(sendsBefore)
    })

    it('enforces per-target and per-Bot sliding-window rate limits and persists audit trail', async () => {
      const devId = await setupPairedDevBot()
      // Add extra joined groups to test the per-Bot window across multiple targets.
      for (let g = 1; g <= 5; g++) {
        await manager.receiveInbound(TG_KEY, {
          channel: 'telegram',
          connection: devId,
          dedupId: `grp-extra-${g}`,
          chatId: `grp-${g}`,
          chatTitle: `Group ${g}`,
          senderId: 'owner-1',
          senderLabel: 'Alice',
          isDirect: false,
          text: `join ${g}`,
        })
        await manager.answerGroup('bot-dev', TG_KEY, `grp-${g}`, true)
      }

      // Unsupported plugin calls do NOT consume rate-limit quota.
      onProactiveSendImpl = async () => ({ answers: [], errors: [] })
      for (let i = 0; i < BOT_CHANNEL_SEND_TARGET_MAX + 2; i++) {
        const res = await manager.sendProactive({
          botId: 'bot-dev',
          channelKey: TG_KEY,
          chatId: 'dm-owner',
          payload: { body: `probe ${i}` },
        })
        expect(res.code).toBe('unsupported')
      }

      // 1. Per-target rate limit: 5 sends succeed, 6th is rate_limited.
      onProactiveSendImpl = async () => ({
        answers: [{ ok: true, messageId: 'ok-msg' }],
        errors: [],
      })
      for (let i = 0; i < BOT_CHANNEL_SEND_TARGET_MAX; i++) {
        const res = await manager.sendProactive({
          botId: 'bot-dev',
          channelKey: TG_KEY,
          chatId: 'dm-owner',
          payload: { body: `burst ${i}` },
        })
        expect(res.ok).toBe(true)
      }
      const blockedTarget = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'too fast' },
      })
      expect(blockedTarget).toMatchObject({ ok: false, code: 'rate_limited' })
      expect(blockedTarget.retryAfterSeconds).toBeGreaterThan(0)

      // Advancing past the target window unlocks dm-owner again.
      now += BOT_CHANNEL_SEND_TARGET_WINDOW_MS + 1_000
      const afterTargetWindow = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'dm-owner',
        payload: { body: 'window passed' },
      })
      expect(afterTargetWindow.ok).toBe(true)

      // 2. Per-Bot window (20 sends / 10m across multiple targets; 6 already consumed above).
      const remaining = BOT_CHANNEL_SEND_BOT_MAX - (BOT_CHANNEL_SEND_TARGET_MAX + 1)
      const groupTargets = ['grp-ops', 'grp-1', 'grp-2', 'grp-3', 'grp-4', 'grp-5']
      for (let i = 0; i < remaining; i++) {
        const res = await manager.sendProactive({
          botId: 'bot-dev',
          channelKey: TG_KEY,
          chatId: groupTargets[i % groupTargets.length]!,
          payload: { body: `fanout ${i}` },
        })
        expect(res.ok).toBe(true)
      }
      const blockedBot = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'grp-5',
        payload: { body: 'bot cap hit' },
      })
      expect(blockedBot).toMatchObject({ ok: false, code: 'rate_limited' })

      // Advancing past the per-Bot window resets the quota.
      now += BOT_CHANNEL_SEND_BOT_WINDOW_MS + 1_000
      const afterBotWindow = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: TG_KEY,
        chatId: 'grp-5',
        payload: { body: 'bot window passed' },
      })
      expect(afterBotWindow.ok).toBe(true)

      // 3. Audit trail persisted and survives reload without exposing credentials.
      await manager.dispose()
      const reloaded = makeManager()
      await reloaded.load()
      const audit = reloaded.recentOutboundAudit('bot-dev')
      expect(audit.length).toBeGreaterThan(0)
      expect(audit.some((entry) => entry.ok && entry.messageId === 'ok-msg')).toBe(true)
      expect(audit.some((entry) => !entry.ok && entry.code === 'rate_limited')).toBe(true)
      expect(JSON.stringify(audit)).not.toContain('111:aaa')
      await reloaded.dispose()
      // Re-initialize manager for afterEach cleanup.
      manager = makeManager()
      await manager.load()
    })

    it('enforces explicit allowlist on shared channels and rejects arbitrary chatIds when allowedChatIds is empty', async () => {
      const SHARED_KEY = 'plugin:bridge:bridge'
      const sharedChan = channel(SHARED_KEY, {
        id: 'bridge',
        title: { en: 'Custom Bridge' },
        shortLabel: 'CB',
        capabilities: {
          sharedApp: true,
          direct: true,
          group: true,
          pairing: true,
          proactiveSend: true,
        },
      })
      installed = [...installed, sharedChan]
      bots = bots.map((b) =>
        b.id === 'bot-dev'
          ? { ...b, channels: { ...b.channels, [SHARED_KEY]: { enabled: true } } }
          : b,
      )
      await manager.configureChannel(SHARED_KEY, {
        enabled: true,
        defaultBotId: 'bot-dev',
        allowGroupMention: true,
        allowedChatIds: [],
      })
      const { code } = manager.startPairing(SHARED_KEY)
      await manager.receiveInbound(SHARED_KEY, {
        dedupId: 'sh-pair-1',
        chatId: 'shared-dm-1',
        senderId: 'owner-shared',
        senderLabel: 'Owner',
        isDirect: true,
        text: `/pair ${code}`,
      })

      onProactiveSendImpl = async () => ({
        answers: [{ ok: true, messageId: 'sh-1' }],
        errors: [],
      })

      // Paired owner DM is allowed.
      const dmOk = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: SHARED_KEY,
        chatId: 'shared-dm-1',
        payload: { body: 'Shared DM push' },
      })
      expect(dmOk).toMatchObject({ ok: true, messageId: 'sh-1' })

      // Arbitrary group chatId is refused when allowedChatIds is empty.
      const unallowed = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: SHARED_KEY,
        chatId: 'shared-grp-random',
        payload: { body: 'Should not broadcast' },
      })
      expect(unallowed).toMatchObject({ ok: false, code: 'target_not_allowed' })

      // Adding chatId to allowedChatIds enables proactive push to that group.
      await manager.configureChannel(SHARED_KEY, { allowedChatIds: ['shared-grp-ops'] })
      expect(
        manager
          .listPairedTargets('bot-dev')
          .filter((t) => t.channelKey === SHARED_KEY)
          .map((t) => t.chatId),
      ).toEqual(['shared-dm-1', 'shared-grp-ops'])

      const allowedGrp = await manager.sendProactive({
        botId: 'bot-dev',
        channelKey: SHARED_KEY,
        chatId: 'shared-grp-ops',
        payload: { body: 'Allowlisted shared group push' },
      })
      expect(allowedGrp).toMatchObject({ ok: true, messageId: 'sh-1' })
    })
  })

  describe('concurrent connect() state preservation and cancellation (#8410)', () => {
    function deferred() {
      let resolve!: () => void
      const promise = new Promise<void>((r) => {
        resolve = r
      })
      return { promise, resolve }
    }

    async function readPersistedConnections(): Promise<Record<string, unknown>> {
      try {
        const raw = await readFile(path.join(tmpDir, 'state', 'bots-channels.json'), 'utf8')
        const parsed = JSON.parse(raw) as { connections?: Record<string, unknown> }
        return parsed.connections ?? {}
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {}
        throw error
      }
    }

    it('preserves concurrent /pair, unbindOwner, and group updates made during runTest() and credentials.set()', async () => {
      const id = await manager.connect('bot-dev', FS_KEY, { appId: 'cli_dev', appSecret: 's1' })

      // 1. Pause reconnect inside runTest() while pairing and group states mutate concurrently.
      const enteredTest = deferred()
      const releaseTest = deferred()
      onTestHookImpl = async (_pluginId, _payload, runDefault) => {
        enteredTest.resolve()
        await releaseTest.promise
        return runDefault()
      }

      const reconnect1 = manager.connect('bot-dev', FS_KEY, { appId: 'cli_dev', appSecret: 's2' })
      await enteredTest.promise

      const { code: code1 } = manager.startPairing(FS_KEY, 'bot-dev')
      expect(
        await manager.receiveInbound(FS_KEY, {
          ...message(id, { channel: 'feishu', senderId: 'ou-owner-1', senderLabel: 'Alice' }),
          dedupId: 'pair-during-test',
          text: `/pair ${code1}`,
        }),
      ).toEqual({ accepted: true, action: 'paired', botId: 'bot-dev' })

      const groupMention = (dedupId: string, chatId: string, chatTitle: string) =>
        manager.receiveInbound(FS_KEY, {
          ...message(id, {
            channel: 'feishu',
            senderId: 'ou-owner-1',
            senderLabel: 'Alice',
            isDirect: false,
            chatId,
            chatTitle,
          }),
          dedupId,
          text: 'hello group',
        })
      await groupMention('g-join-1', 'grp-join', 'Join Group')
      await manager.answerGroup('bot-dev', FS_KEY, 'grp-join', true)
      await groupMention('g-ask-1', 'grp-ask', 'Ask Group')
      await groupMention('g-dec-1', 'grp-dec', 'Declined Group')
      await manager.answerGroup('bot-dev', FS_KEY, 'grp-dec', false)

      releaseTest.resolve()
      expect(await reconnect1).toBe(id)
      onTestHookImpl = null

      const afterTest = connectionOf(FS_KEY, 'bot-dev')
      expect(store.get(id)).toEqual({ appId: 'cli_dev', appSecret: 's2' })
      expect(afterTest?.owners.map((o) => o.id)).toEqual(['ou-owner-1'])
      expect(
        afterTest?.groups?.map((g) => [g.chatId, g.state]).sort(([a], [b]) => a!.localeCompare(b!)),
      ).toEqual([
        ['grp-ask', 'asking'],
        ['grp-dec', 'declined'],
        ['grp-join', 'joined'],
      ])
      expect(
        manager
          .listPairedTargets('bot-dev')
          .map((t) => t.chatId)
          .sort(),
      ).toEqual(['dm-1', 'grp-join'])

      // 2. Pause reconnect inside credentials.set() while pairing, unbinding, approving, and removing groups.
      const enteredCredSet = deferred()
      const releaseCredSet = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.appSecret === 's3') {
          enteredCredSet.resolve()
          await releaseCredSet.promise
        }
        apply()
      }

      const reconnect2 = manager.connect('bot-dev', FS_KEY, { appId: 'cli_dev', appSecret: 's3' })
      await enteredCredSet.promise

      const { code: code2 } = manager.startPairing(FS_KEY, 'bot-dev')
      expect(
        await manager.receiveInbound(FS_KEY, {
          ...message(id, {
            channel: 'feishu',
            chatId: 'dm-2',
            senderId: 'ou-owner-2',
            senderLabel: 'Bob',
          }),
          dedupId: 'pair-during-cred-set',
          text: `/pair ${code2}`,
        }),
      ).toEqual({ accepted: true, action: 'paired', botId: 'bot-dev' })
      await manager.unbindOwner('bot-dev', FS_KEY, 'ou-owner-1')
      await manager.answerGroup('bot-dev', FS_KEY, 'grp-ask', true)
      await manager.removeGroup('bot-dev', FS_KEY, 'grp-dec')

      releaseCredSet.resolve()
      expect(await reconnect2).toBe(id)
      onCredentialsSetImpl = null

      const afterCredSet = connectionOf(FS_KEY, 'bot-dev')
      expect(store.get(id)).toEqual({ appId: 'cli_dev', appSecret: 's3' })
      expect(afterCredSet?.owners.map((o) => o.id)).toEqual(['ou-owner-2'])
      expect(
        afterCredSet?.groups
          ?.map((g) => [g.chatId, g.state])
          .sort(([a], [b]) => a!.localeCompare(b!)),
      ).toEqual([
        ['grp-ask', 'joined'],
        ['grp-join', 'joined'],
      ])

      // 3. Preserved concurrent updates survive reload from disk.
      await manager.dispose()
      manager = makeManager()
      await manager.load()
      const reloaded = connectionOf(FS_KEY, 'bot-dev')
      expect(reloaded?.owners.map((o) => o.id)).toEqual(['ou-owner-2'])
      expect(
        reloaded?.groups?.map((g) => [g.chatId, g.state]).sort(([a], [b]) => a!.localeCompare(b!)),
      ).toEqual([
        ['grp-ask', 'joined'],
        ['grp-join', 'joined'],
      ])
    })

    it('still clears connection-scoped owners when switching to a different app identity during concurrent pairing', async () => {
      const id = await manager.connect('bot-dev', FS_KEY, { appId: 'cli_old', appSecret: 's1' })
      const enteredTest = deferred()
      const releaseTest = deferred()
      onTestHookImpl = async (_pluginId, _payload, runDefault) => {
        enteredTest.resolve()
        await releaseTest.promise
        return runDefault()
      }

      const switchApp = manager.connect('bot-dev', FS_KEY, { appId: 'cli_new', appSecret: 's2' })
      await enteredTest.promise
      await pairOwner('bot-dev', FS_KEY)
      expect(connectionOf(FS_KEY, 'bot-dev')?.owners).toHaveLength(1)

      releaseTest.resolve()
      expect(await switchApp).toBe(id)
      onTestHookImpl = null

      const updated = connectionOf(FS_KEY, 'bot-dev')
      expect(updated?.identity).toEqual({ id: 'cli_new', label: 'App cli_new' })
      expect(updated?.owners).toEqual([])
      expect(manager.listPairedTargets('bot-dev')).toEqual([])
    })

    it('aborts reconnect and cleans up credentials on concurrent disconnect() during runTest() or credentials.set()', async () => {
      // 1. Concurrent disconnect() during runTest() aborts before touching the key store.
      const id1 = await manager.connect('bot-dev', TG_KEY, { botToken: '111:old' })
      const enteredTest = deferred()
      const releaseTest = deferred()
      onTestHookImpl = async (_pluginId, _payload, runDefault) => {
        enteredTest.resolve()
        await releaseTest.promise
        return runDefault()
      }
      const writesDuringTest: Array<{
        id: string
        values: Readonly<Record<string, string>> | null
      }> = []
      onCredentialsSetImpl = async (connId, values, apply) => {
        writesDuringTest.push({ id: connId, values })
        apply()
      }

      const reconnectDuringTest = manager.connect('bot-dev', TG_KEY, { botToken: '111:new' })
      await enteredTest.promise
      await manager.disconnect('bot-dev', TG_KEY)
      releaseTest.resolve()

      await expect(reconnectDuringTest).rejects.toMatchObject({ code: 'unavailable' })
      onTestHookImpl = null
      onCredentialsSetImpl = null

      expect(writesDuringTest).toEqual([{ id: id1, values: null }])
      expect(connectionOf(TG_KEY, 'bot-dev')).toBeUndefined()
      expect(store.has(id1)).toBe(false)
      expect(await readPersistedConnections()).toEqual({})

      // 2. Concurrent disconnect() during credentials.set() aborts write-back and deletes newly saved credentials.
      const id2 = await manager.connect('bot-dev', TG_KEY, { botToken: '111:old2' })
      const enteredCredSet = deferred()
      const releaseCredSet = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.botToken === '111:new2') {
          enteredCredSet.resolve()
          // Pause before applying so connect()'s write lands AFTER disconnect()'s null delete.
          await releaseCredSet.promise
        }
        apply()
      }

      const reconnectDuringCredSet = manager.connect('bot-dev', TG_KEY, { botToken: '111:new2' })
      await enteredCredSet.promise
      await manager.disconnect('bot-dev', TG_KEY)
      expect(connectionOf(TG_KEY, 'bot-dev')).toBeUndefined()
      expect(store.has(id2)).toBe(false)

      releaseCredSet.resolve()
      await expect(reconnectDuringCredSet).rejects.toMatchObject({ code: 'unavailable' })
      onCredentialsSetImpl = null

      expect(connectionOf(TG_KEY, 'bot-dev')).toBeUndefined()
      expect(store.has(id2)).toBe(false)
      expect(store.size).toBe(0)
      expect(await readPersistedConnections()).toEqual({})

      // Reloading from disk confirms the disconnected connection was never revived.
      await manager.dispose()
      manager = makeManager()
      await manager.load()
      expect(connectionOf(TG_KEY, 'bot-dev')).toBeUndefined()
    })

    it('aborts first-time connect() and cleans up credentials on concurrent disconnect()', async () => {
      // 1. First-time connect() cancelled by disconnect() during runTest().
      const enteredTest = deferred()
      const releaseTest = deferred()
      onTestHookImpl = async (_pluginId, _payload, runDefault) => {
        enteredTest.resolve()
        await releaseTest.promise
        return runDefault()
      }

      const firstDuringTest = manager.connect('bot-dev', TG_KEY, { botToken: '111:first' })
      await enteredTest.promise
      await manager.disconnect('bot-dev', TG_KEY)
      releaseTest.resolve()

      await expect(firstDuringTest).rejects.toMatchObject({ code: 'unavailable' })
      onTestHookImpl = null
      expect(connectionOf(TG_KEY, 'bot-dev')).toBeUndefined()
      expect(store.size).toBe(0)

      // 2. First-time connect() cancelled by disconnect() during credentials.set().
      const enteredCredSet = deferred()
      const releaseCredSet = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.botToken === '111:first2') {
          enteredCredSet.resolve()
          await releaseCredSet.promise
        }
        apply()
      }

      const firstDuringCredSet = manager.connect('bot-dev', TG_KEY, { botToken: '111:first2' })
      await enteredCredSet.promise
      await manager.disconnect('bot-dev', TG_KEY)
      releaseCredSet.resolve()

      await expect(firstDuringCredSet).rejects.toMatchObject({ code: 'unavailable' })
      onCredentialsSetImpl = null
      expect(connectionOf(TG_KEY, 'bot-dev')).toBeUndefined()
      expect(store.size).toBe(0)
      expect(await readPersistedConnections()).toEqual({})
    })

    it('handles superseded concurrent connect(), removeBot(), dispose(), and duplicate identity races cleanly', async () => {
      // 1. Newer concurrent first-time connect() supersedes an older in-flight connect() without orphan credentials.
      const enteredFirstCred = deferred()
      const releaseFirstCred = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.botToken === '111:stale') {
          enteredFirstCred.resolve()
          await releaseFirstCred.promise
        }
        apply()
      }

      const staleConnect = manager.connect('bot-dev', TG_KEY, { botToken: '111:stale' })
      await enteredFirstCred.promise
      const winningId = await manager.connect('bot-dev', TG_KEY, { botToken: '111:winner' })
      releaseFirstCred.resolve()

      await expect(staleConnect).rejects.toMatchObject({ code: 'unavailable' })
      onCredentialsSetImpl = null

      const tgConns = manager.listChannels().find((c) => c.channelKey === TG_KEY)?.connections ?? []
      expect(tgConns.map((c) => c.id)).toEqual([winningId])
      expect([...store.entries()]).toEqual([[winningId, { botToken: '111:winner' }]])

      // 2. Newer concurrent reconnect supersedes older reconnect without clobbering the winner's credentials.
      const enteredOldReconnect = deferred()
      const releaseOldReconnect = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.botToken === '111:old-reconnect') {
          apply()
          enteredOldReconnect.resolve()
          await releaseOldReconnect.promise
          return
        }
        apply()
      }

      const oldReconnect = manager.connect('bot-dev', TG_KEY, { botToken: '111:old-reconnect' })
      await enteredOldReconnect.promise
      expect(await manager.connect('bot-dev', TG_KEY, { botToken: '111:new-reconnect' })).toBe(
        winningId,
      )
      releaseOldReconnect.resolve()

      await expect(oldReconnect).rejects.toMatchObject({ code: 'unavailable' })
      onCredentialsSetImpl = null
      expect(store.get(winningId)).toEqual({ botToken: '111:new-reconnect' })

      // 3. Concurrent duplicate identity race across two Bots rejects the late writer and cleans its credentials.
      const enteredDupCred = deferred()
      const releaseDupCred = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.botToken === '333:shared-race-b') {
          enteredDupCred.resolve()
          await releaseDupCred.promise
        }
        apply()
      }

      const lifeDup = manager.connect('bot-life', TG_KEY, { botToken: '333:shared-race-b' })
      await enteredDupCred.promise
      await manager.connect('bot-dev', TG_KEY, { botToken: '333:shared-race-a' })
      releaseDupCred.resolve()

      await expect(lifeDup).rejects.toMatchObject({ code: 'duplicate' })
      onCredentialsSetImpl = null
      expect(connectionOf(TG_KEY, 'bot-life')).toBeUndefined()
      expect([...store.keys()]).toEqual([winningId])

      // 4. Concurrent removeBot() during connect() aborts and cleans up newly written credentials.
      const enteredRemoveCred = deferred()
      const releaseRemoveCred = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.botToken === '444:removed') {
          enteredRemoveCred.resolve()
          await releaseRemoveCred.promise
        }
        apply()
      }

      const removedBotConnect = manager.connect('bot-life', TG_KEY, { botToken: '444:removed' })
      await enteredRemoveCred.promise
      await manager.removeBot('bot-life')
      releaseRemoveCred.resolve()

      await expect(removedBotConnect).rejects.toMatchObject({ code: 'unavailable' })
      onCredentialsSetImpl = null
      expect(connectionOf(TG_KEY, 'bot-life')).toBeUndefined()
      expect([...store.keys()]).toEqual([winningId])

      // 5. Concurrent dispose() during first-time connect() aborts and cleans up newly written credentials.
      const enteredDisposeCred = deferred()
      const releaseDisposeCred = deferred()
      onCredentialsSetImpl = async (_connId, values, apply) => {
        if (values?.appId === 'cli_disposed') {
          enteredDisposeCred.resolve()
          await releaseDisposeCred.promise
        }
        apply()
      }

      const disposedConnect = manager.connect('bot-dev', FS_KEY, {
        appId: 'cli_disposed',
        appSecret: 'sec',
      })
      await enteredDisposeCred.promise
      await manager.dispose()
      releaseDisposeCred.resolve()

      await expect(disposedConnect).rejects.toMatchObject({ code: 'unavailable' })
      onCredentialsSetImpl = null
      expect(connectionOf(FS_KEY, 'bot-dev')).toBeUndefined()
      expect([...store.keys()]).toEqual([winningId])
    })

    it('logs a warning without message text or sender identity when dropping an unrecognized role (#11255)', async () => {
      const GH_KEY = 'plugin:issues:issues'
      const issuesChannel = channel(GH_KEY, {
        id: 'issues',
        title: { en: 'Issues' },
        shortLabel: 'GH',
        capabilities: { direct: false, group: true, pairing: false },
        connection: { fields: [tokenField], ownerIdentity: 'connection' },
      })
      installed = [...installed, issuesChannel]
      bots = bots.map((bot) =>
        bot.id === 'bot-dev'
          ? { ...bot, channels: { ...bot.channels, [GH_KEY]: { enabled: true } } }
          : bot,
      )
      await manager.syncAll()

      const connId = await manager.connect('bot-dev', GH_KEY, { botToken: 'pat-test' })
      logs = []

      const dropped = await manager.receiveInbound(GH_KEY, {
        connection: connId,
        dedupId: 'issue-1',
        chatId: 'org/repo',
        chatTitle: 'org/repo',
        isDirect: false,
        senderId: 'external-user-77',
        senderLabel: 'AlicePrivateUser',
        text: 'Secret issue description body',
        role: 'other',
      })

      expect(dropped).toEqual({
        accepted: false,
        action: 'ignored',
        botId: 'bot-dev',
        reason: 'The sender gets no answer',
      })
      const roleWarns = logs.filter(
        (entry) =>
          entry.level === 'warn' &&
          entry.message.includes('role=other') &&
          entry.message.includes(GH_KEY),
      )
      expect(roleWarns).toHaveLength(1)
      expect(roleWarns[0]!.message).not.toContain('Secret issue description body')
      expect(roleWarns[0]!.message).not.toContain('AlicePrivateUser')
      expect(roleWarns[0]!.message).not.toContain('external-user-77')

      // A declared role ignored by policy does not emit an unrecognized-role warning.
      const tgConnId = await manager.connect('bot-dev', TG_KEY, { botToken: '222:bbb' })
      await pairOwner('bot-dev')
      logs = []
      const policyDropped = await manager.receiveInbound(TG_KEY, {
        ...message(tgConnId, { senderId: 'stranger-1', senderLabel: 'Bob', chatId: 'dm-stranger' }),
        dedupId: 'stranger-1',
        text: 'hello',
      })
      expect(policyDropped).toMatchObject({
        accepted: false,
        action: 'ignored',
        reason: 'The sender gets no answer',
      })
      expect(logs.filter((entry) => entry.message.includes('unrecognized role'))).toEqual([])
    })
  })
})
