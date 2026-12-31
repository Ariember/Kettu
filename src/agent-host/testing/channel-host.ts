// A Bot channel from end to end: the whole host with the fake agent, a direct in-process test
// channel transport, and a scripted chat service the test drives.

import type { BotView } from '@shared/bots'
import {
  BOT_CHANNEL_EVENTS,
  type BotChannelBindingPatch,
  type BotChannelDefinition,
  type BotChannelView,
} from '../bots/channels/types'
import {
  inProcessLauncher,
  loadFakeAgent,
  startTestHost,
  type InProcessLauncher,
  type TestHost,
  type TestPort,
} from './harness'

/** A prompt as the agent got it, with the mode it was in. */
export interface AgentPrompt {
  text: string
  mode: string
}

export interface ChannelChatSender {
  id: string
  name: string
  guest: boolean
  bot: boolean
}

export interface ChannelChatTopic {
  id: string
  name: string
}

export interface ChannelChatSent {
  room: string
  topic: string | null
  text: string
}

/** The fake agent, with every prompt and mode that reaches it noted on the way. */
function watched(base: InProcessLauncher, prompts: AgentPrompt[]): InProcessLauncher {
  const modes = new Map<string, string>()
  return {
    ...base,
    launch: (...args) => {
      const launched = base.launch(...args)
      const { transport } = launched
      if (!('stream' in transport)) return launched
      const tap = new TransformStream({
        transform(message: { method?: string; params?: Record<string, unknown> }, controller) {
          const params = message.params ?? {}
          const session = String(params.sessionId)
          if (message.method === 'session/set_config_option' && params.configId === 'mode') {
            modes.set(session, String(params.value))
          }
          if (message.method === 'session/prompt') {
            const blocks = params.prompt as { text?: string }[]
            const text = blocks.map((block) => block.text ?? '').join('')
            prompts.push({ text, mode: modes.get(session) ?? 'default' })
          }
          controller.enqueue(message)
        },
      })
      void tap.readable.pipeTo(transport.stream.writable as never).catch(() => {})
      const stream = { readable: transport.stream.readable, writable: tap.writable }
      return { ...launched, transport: { ...transport, stream } as typeof transport }
    },
  }
}

const CHANNEL_ID = 'example-chat'
const CHANNEL_KEY = 'plugin:example-chat:example-chat'

const EXAMPLE_CHANNEL: BotChannelDefinition = {
  channelKey: CHANNEL_KEY,
  title: 'Example Chat',
  channel: {
    id: CHANNEL_ID,
    title: { en: 'Example Chat' },
    capabilities: { direct: true, group: true },
    connection: {
      ownerIdentity: 'platform',
      fields: [{ key: 'token', type: 'secret', title: 'Bot token', required: true }],
    },
    roles: [
      { id: 'member', title: { en: 'Team members' }, default: 'ask' },
      {
        id: 'guest',
        title: { en: 'Guests' },
        default: 'ignore',
        choices: ['ignore', 'ask'],
      },
    ],
  },
}

export interface ChannelHost {
  host: TestHost
  window: TestPort
  channelKey: string
  sent: ChannelChatSent[]
  prompts: AgentPrompt[]
  /** The prompt that holds `text`, once the agent got it. */
  prompted(text: string): Promise<AgentPrompt>
  channels(): Promise<BotChannelView[]>
  answerReply(params: {
    botId: string
    replyId: string
    action: 'send' | 'keep'
    text?: string
  }): Promise<unknown>
  addBot(handle: string, credentials: Record<string, string>): Promise<ChannelBot>
  /** Delivers an inbound chat message to the Bot connected with `token`. */
  say(
    token: string,
    from: ChannelChatSender,
    text: string,
    topic: ChannelChatTopic | null,
    room?: string,
  ): Promise<unknown>
}

export interface ChannelBot {
  id: string
  view(): Promise<BotView>
  /** The open channel chats: the key or place each is about, and its session. */
  chats(): Promise<{ key: string | null; title: string; sessionId: string | null }[]>
  bind(binding: BotChannelBindingPatch): Promise<BotView>
  pairingCode(): Promise<string>
  /** Lets a group in, once the Bot was mentioned there. */
  join(chatId: string): Promise<void>
}

export async function startChannelHost(options: { dir?: string } = {}): Promise<ChannelHost> {
  const prompts: AgentPrompt[] = []
  const sent: ChannelChatSent[] = []
  const tokenToConnection = new Map<string, string>()
  let ids = 0

  const base = inProcessLauncher(await loadFakeAgent(), {
    FAKE_AGENT_EXTRA_MODES: 'default,acceptEdits,bypassPermissions',
  })
  const host = await startTestHost({
    fakeAs: ['claude-code'],
    launcher: watched(base, prompts),
    ...(options.dir ? { userDataPath: options.dir } : {}),
  })

  const { channels } = host.host.bots
  const identityFor = (
    connectionId: string,
    credentials?: Record<string, string>,
  ): { id: string; label: string } => {
    const token = credentials?.token ?? connectionId
    return { id: `bot-${token}`, label: token }
  }

  channels.setTransport({
    channels: () => [EXAMPLE_CHANNEL],
    deliver: async (_channelKey, event, payload) => {
      const data = payload as {
        connection?: { id: string }
        credentials?: Record<string, string>
        chatId?: string
        threadId?: string | null
        payload?: { body: string }
      }
      if (event === BOT_CHANNEL_EVENTS.start && data.connection) {
        const identity = identityFor(data.connection.id, data.credentials)
        tokenToConnection.set(identity.label, data.connection.id)
        channels.reportStatus(CHANNEL_KEY, {
          connection: data.connection.id,
          state: 'connected',
          identity,
        })
      } else if (event === BOT_CHANNEL_EVENTS.stop && data.connection) {
        for (const [token, connId] of tokenToConnection.entries()) {
          if (connId === data.connection.id) tokenToConnection.delete(token)
        }
      } else if (event === BOT_CHANNEL_EVENTS.reply && data.payload) {
        sent.push({
          room: data.chatId ?? '',
          topic: data.threadId ?? null,
          text: data.payload.body,
        })
      }
    },
    hook: async (_channelKey, event, payload) => {
      if (event === BOT_CHANNEL_EVENTS.test) {
        const { connection, credentials } = payload as {
          connection?: { id: string }
          credentials?: Record<string, string>
        }
        if (!connection) return [{ ok: false, error: 'No connection' }]
        return [{ ok: true, identity: identityFor(connection.id, credentials) }]
      }
      return []
    },
  })

  // Main has read its key store, which holds nothing yet.
  host.host.setMarketKeys({}, {}, {}, undefined, {}, {})

  const window = host.connect()
  const channelKey = CHANNEL_KEY

  const until = async <T>(what: string, look: () => T | undefined | Promise<T | undefined>) => {
    const end = Date.now() + 15_000
    for (;;) {
      const found = await look()
      if (found !== undefined) return found
      if (Date.now() > end) throw new Error(`Timed out waiting for ${what}`)
      await new Promise((resolve) => setTimeout(resolve, 20))
    }
  }

  const botOf = (id: string): ChannelBot => {
    const view = () => window.request('bots.get', { botId: id })
    return {
      id,
      view,
      chats: async () =>
        ((await view()).chats ?? [])
          .filter((chat) => chat.kind === 'channel' && !chat.archived)
          .map(({ title, sessionId, channel: place }) => ({
            key: place?.key ?? null,
            title,
            sessionId,
          })),
      bind: (binding) => host.host.bots.bindChannel(id, channelKey, binding),
      pairingCode: async () => (await host.host.bots.startChannelPairing(channelKey, id)).code,
      join: async (chatId) => {
        await until(`a mention in ${chatId}`, async () => {
          const [listed] = await host.host.bots.listChannels()
          const connection = listed?.connections?.find((item) => item.botId === id)
          return connection?.groups?.find((group) => group.chatId === chatId)
        })
        await host.host.bots.answerChannelGroup(id, channelKey, chatId, true)
      },
    }
  }

  return {
    host,
    window,
    channelKey,
    sent,
    prompts,
    prompted: (text) =>
      until(`the agent to get "${text}"`, () => prompts.find((item) => item.text.includes(text))),
    channels: () => host.host.bots.listChannels(),
    answerReply: ({ botId, replyId, action, text }) =>
      host.host.bots.answerChannelReply(botId, replyId, action, text),
    addBot: async (handle, credentials) => {
      const { id } = await window.request('bots.create', {
        name: handle,
        handle,
        agentId: 'claude-code',
        grants: [],
      })
      await host.host.bots.connectChannel(id, channelKey, credentials)
      return botOf(id)
    },
    say: async (token, from, text, topic, room = 'team') => {
      const connection = await until(`connection for ${token}`, () => tokenToConnection.get(token))
      const id = `m${++ids}`
      return channels.receiveInbound(CHANNEL_KEY, {
        connection,
        dedupId: id,
        chatId: topic ? room : 'dm',
        threadId: topic?.id,
        messageId: id,
        senderId: from.id,
        senderLabel: from.name,
        isDirect: topic === null,
        text,
        key: topic?.id,
        keyTitle: topic?.name,
        role: from.guest ? 'guest' : 'member',
        fromBot: from.bot,
      })
    },
  }
}
