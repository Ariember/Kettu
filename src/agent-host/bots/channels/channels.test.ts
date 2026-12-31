// Unit tests for Bot channels on a shared app: shared pairing, @handle / /handle /
// scope / default-Bot routing, 24h deduplication and channel lifecycle.
// Per-Bot connections are in connections.test.ts.

import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { DEFAULT_BOT_LIMITS, type Bot } from '@shared/bots'
import { BotChannelManager, type BotChannelTransport } from './manager'
import {
  BOT_CHANNEL_EVENTS,
  type BotChannelDefinition,
  type BotChannelEvent,
  type BotChannelView,
  type ChannelInboundMessage,
} from './types'

const TG_KEY = 'plugin:telegram:telegram'
const GH_KEY = 'plugin:github:github'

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

function makeChannel(
  channelKey: string,
  channelId: string,
  overrides: Partial<BotChannelDefinition> = {},
): BotChannelDefinition {
  return {
    channelKey,
    title: `${channelId.toUpperCase()} Channel`,
    channel: {
      id: channelId,
      title: { en: `${channelId.toUpperCase()} Channel` },
      shortLabel: channelId.slice(0, 2).toUpperCase(),
      capabilities: {
        direct: true,
        group: true,
        pairing: true,
        sharedApp: true,
        replyModes: ['summary', 'full'],
      },
      howToAsk: '@{{handle}} ...',
    },
    ...overrides,
  }
}

describe('Shared-app BotChannelManager', () => {
  let tmpDir = ''
  let installed: BotChannelDefinition[] = []
  let bots: Bot[] = []
  let deliveredEvents: { channelKey: string; event: BotChannelEvent; payload: unknown }[] = []
  let inboundMessages: ChannelInboundMessage[] = []
  let broadcasts: BotChannelView[][] = []
  let onAuthorizedImpl: (
    msg: ChannelInboundMessage,
  ) => Promise<{ accepted: boolean; reply?: string; reason?: string }>
  let manager: BotChannelManager

  beforeEach(async () => {
    tmpDir = await mkdtemp(path.join(os.tmpdir(), 'kettu-bot-channels-'))
    const tg = makeChannel(TG_KEY, 'telegram')
    const gh = makeChannel(GH_KEY, 'github', {
      title: 'GitHub',
      channel: {
        id: 'github',
        title: { en: 'GitHub' },
        shortLabel: 'GH',
        capabilities: {
          direct: false,
          group: false,
          pairing: false,
          scopes: true,
          replyModes: ['review_first', 'auto', 'kettu_only'],
        },
        howToAsk: '@kettu-bots {{handle}} ...',
      },
    })
    installed = [tg, gh]
    bots = [
      makeBot('bot-dev', 'dev', {
        channels: {
          [tg.channelKey]: { enabled: true, replyLength: 'summary' },
          [gh.channelKey]: { enabled: true, replyMode: 'review_first', scope: ['KettuAI/Kettu'] },
        },
      }),
      makeBot('bot-rev', 'reviewer', {
        channels: {
          [tg.channelKey]: { enabled: true, replyLength: 'full' },
          [gh.channelKey]: { enabled: true, replyMode: 'auto' },
        },
      }),
    ]
    deliveredEvents = []
    inboundMessages = []
    broadcasts = []
    onAuthorizedImpl = async (msg) => {
      inboundMessages.push(msg)
      return { accepted: true, reply: 'Queued' }
    }

    const transport: BotChannelTransport = {
      channels: () => installed,
      deliver: async (channelKey, event, payload) => {
        deliveredEvents.push({ channelKey, event, payload })
      },
      hook: async () => [{ ok: true, label: '@demo_bot' }],
    }

    manager = new BotChannelManager({
      userDataPath: tmpDir,
      locale: () => 'en',
      bots: () => bots,
      botById: (id) => bots.find((b) => b.id === id),
      transport,
      credentials: { loaded: () => true, get: () => null, set: async () => {} },
      onAuthorizedMessage: (msg) => onAuthorizedImpl(msg),
      onStatusCommand: (botId) => `status:${botId}`,
      onStopCommand: async (botId) => `stopped:${botId}`,
      onChannelsChanged: (list) => broadcasts.push(list),
      log: () => {},
    })
    await manager.load()
  })

  afterEach(async () => {
    await manager?.dispose()
    if (tmpDir) {
      await rm(tmpDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 })
    }
  })

  it('starts and stops channels based on shared config', async () => {
    expect(deliveredEvents).toHaveLength(0)

    await manager.configureChannel(TG_KEY, { enabled: true, defaultBotId: 'bot-dev' })
    expect(
      deliveredEvents.some((e) => e.channelKey === TG_KEY && e.event === BOT_CHANNEL_EVENTS.start),
    ).toBe(true)

    await manager.configureChannel(TG_KEY, { enabled: false })
    expect(
      deliveredEvents.some((e) => e.channelKey === TG_KEY && e.event === BOT_CHANNEL_EVENTS.stop),
    ).toBe(true)
  })

  it('answers the retired /new with how to start over, without routing it', async () => {
    await manager.configureChannel(TG_KEY, { enabled: true, defaultBotId: 'bot-dev' })
    const pair = manager.startPairing(TG_KEY)
    const base = { chatId: 'chat-1', senderId: 'user-42', senderLabel: 'A' }
    await manager.receiveInbound(TG_KEY, {
      ...base,
      dedupId: 'n-1',
      isDirect: true,
      text: `/pair ${pair.code}`,
    })
    deliveredEvents = []
    const direct = await manager.receiveInbound(TG_KEY, {
      ...base,
      dedupId: 'n-3',
      isDirect: true,
      text: '/new',
    })
    expect(direct).toEqual({ accepted: false, action: 'command', botId: 'bot-dev' })
    const reply = deliveredEvents.find((e) => e.event === BOT_CHANNEL_EVENTS.reply)
    expect((reply?.payload as { payload: { body: string } }).payload.body).toMatch(/archive/i)
    expect(inboundMessages).toEqual([])
  })

  it('enforces shared /pair binding across all Bots and routes by @handle, /handle or defaultBotId', async () => {
    await manager.configureChannel(TG_KEY, { enabled: true, defaultBotId: 'bot-dev' })

    // Unpaired owner is rejected.
    const rejected = await manager.receiveInbound(TG_KEY, {
      dedupId: 'msg-1',
      chatId: 'chat-1',
      senderId: 'user-42',
      senderLabel: 'Alice',
      isDirect: true,
      text: 'Hello',
    })
    expect(rejected.accepted).toBe(false)
    expect(inboundMessages).toHaveLength(0)

    // Pair once on the channel -> shared by both dev and reviewer Bots.
    const pair = manager.startPairing(TG_KEY)
    const paired = await manager.receiveInbound(TG_KEY, {
      dedupId: 'msg-2',
      chatId: 'chat-1',
      senderId: 'user-42',
      senderLabel: 'Alice',
      isDirect: true,
      text: `/pair ${pair.code}`,
    })
    expect(paired).toEqual({ accepted: true, action: 'paired' })
    expect(manager.listChannels().find((c) => c.channelKey === TG_KEY)?.mode).toBe('shared')

    // Explicit @reviewer routes to reviewer with prefix stripped.
    const toReviewer = await manager.receiveInbound(TG_KEY, {
      dedupId: 'msg-3',
      chatId: 'chat-1',
      senderId: 'user-42',
      senderLabel: 'Alice',
      isDirect: true,
      text: '@reviewer check PR #12',
    })
    expect(toReviewer).toEqual({ accepted: true, action: 'routed', botId: 'bot-rev' })
    expect(inboundMessages[0]?.botId).toBe('bot-rev')
    expect(inboundMessages[0]?.text).toBe('check PR #12')

    // Slash prefix `/reviewer` also routes cleanly.
    const slashToReviewer = await manager.receiveInbound(TG_KEY, {
      dedupId: 'msg-4',
      chatId: 'chat-1',
      senderId: 'user-42',
      senderLabel: 'Alice',
      isDirect: true,
      text: '/reviewer audit auth.ts',
    })
    expect(slashToReviewer).toEqual({ accepted: true, action: 'routed', botId: 'bot-rev' })

    // Plain message without handle falls back to defaultBotId (bot-dev).
    const toDefault = await manager.receiveInbound(TG_KEY, {
      dedupId: 'msg-5',
      chatId: 'chat-1',
      senderId: 'user-42',
      senderLabel: 'Alice',
      isDirect: true,
      text: 'Summarize today work',
    })
    expect(toDefault).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })

    // Duplicate dedupId is ignored idempotently.
    const dup = await manager.receiveInbound(TG_KEY, {
      dedupId: 'msg-5',
      chatId: 'chat-1',
      senderId: 'user-42',
      senderLabel: 'Alice',
      isDirect: true,
      text: 'Summarize today work',
    })
    expect(dup.action).toBe('deduped')
    expect(inboundMessages).toHaveLength(3)
  })

  it('routes non-pairing webhook channels by explicit handle or scope and invokes test hook', async () => {
    await manager.configureChannel(GH_KEY, { enabled: true })

    const res = await manager.receiveInbound(GH_KEY, {
      dedupId: 'del-99',
      chatId: 'KettuAI/Kettu',
      threadId: '42',
      deliveryId: 'del-99',
      senderId: 'gh-1',
      senderLabel: 'octocat',
      isDirect: false,
      scope: 'KettuAI/Kettu',
      text: 'Please review the diff',
    })
    expect(res).toEqual({ accepted: true, action: 'routed', botId: 'bot-dev' })
    expect(inboundMessages[0]?.channelShortLabel).toBe('GH')

    const testRes = await manager.testChannel(GH_KEY)
    expect(testRes).toEqual({ ok: true, label: '@demo_bot' })
  })

  it('restarts running/errored channels on proxy change and recovers errored channels after a successful test', async () => {
    await manager.configureChannel(TG_KEY, { enabled: true, defaultBotId: 'bot-dev' })
    expect(deliveredEvents.filter((e) => e.event === BOT_CHANNEL_EVENTS.start)).toHaveLength(1)

    // Simulate Telegram failing initial probe (e.g. proxy was off).
    manager.reportStatus(TG_KEY, {
      state: 'error',
      detail: 'Timed out reaching api.telegram.org directly',
    })
    expect(manager.listChannels().find((c) => c.channelKey === TG_KEY)?.state).toBe('error')

    // Changing Kettu proxy settings triggers stop + start for enabled channels (not disabled ones).
    deliveredEvents = []
    await manager.restartRunningChannels()
    expect(deliveredEvents.map((e) => [e.channelKey, e.event])).toEqual([
      [TG_KEY, BOT_CHANNEL_EVENTS.stop],
      [TG_KEY, BOT_CHANNEL_EVENTS.start],
    ])

    // If the channel is in error again and the user clicks "Test connection" once a proxy is on,
    // a passing test automatically restarts the channel so long-polling and `/pair` resume.
    manager.reportStatus(TG_KEY, {
      state: 'error',
      detail: 'Timed out reaching api.telegram.org directly',
    })
    deliveredEvents = []
    const res = await manager.testChannel(TG_KEY)
    expect(res).toEqual({ ok: true, label: '@demo_bot' })
    expect(deliveredEvents.map((e) => [e.channelKey, e.event])).toEqual([
      [TG_KEY, BOT_CHANNEL_EVENTS.stop],
      [TG_KEY, BOT_CHANNEL_EVENTS.start],
    ])
  })

  it('defers 24h dedup on shared-app routing failure and blocks concurrent in-flight duplicates', async () => {
    await manager.configureChannel(GH_KEY, { enabled: true })

    let releaseFirst!: (res: { accepted: boolean; reason?: string }) => void
    let calls = 0
    onAuthorizedImpl = async (msg) => {
      calls++
      if (calls === 1) {
        return new Promise((resolve) => {
          releaseFirst = resolve
        })
      }
      inboundMessages.push(msg)
      return { accepted: true, reply: 'Queued' }
    }

    const payload = {
      dedupId: 'gh-del-retry',
      chatId: 'KettuAI/Kettu',
      threadId: '101',
      deliveryId: 'gh-del-retry',
      senderId: 'gh-1',
      senderLabel: 'octocat',
      isDirect: false,
      scope: 'KettuAI/Kettu',
      text: 'Investigate flaky CI',
    }

    const p1 = manager.receiveInbound(GH_KEY, payload)
    // Concurrent duplicate during async routing is blocked by the in-flight dedup guard.
    expect(await manager.receiveInbound(GH_KEY, payload)).toEqual({
      accepted: false,
      action: 'deduped',
      reason: 'Duplicate delivery',
    })

    // First routing failure does not commit 24h dedup, so retry succeeds.
    releaseFirst({ accepted: false, reason: 'host temporarily unreachable' })
    expect(await p1).toEqual({
      accepted: false,
      action: 'routed',
      botId: 'bot-dev',
      reason: 'host temporarily unreachable',
    })

    expect(await manager.receiveInbound(GH_KEY, payload)).toEqual({
      accepted: true,
      action: 'routed',
      botId: 'bot-dev',
    })
    expect(inboundMessages).toHaveLength(1)

    // Subsequent duplicate after success hits persistent 24h dedup.
    expect(await manager.receiveInbound(GH_KEY, payload)).toEqual({
      accepted: false,
      action: 'deduped',
      reason: 'Duplicate delivery',
    })
  })
})
