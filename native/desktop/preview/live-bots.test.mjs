// Run alone with `node native/desktop/preview/live-bots.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_TOKEN = 'bot-secret-token-canary-7721'
const CHANNEL_KEY = 'plugin:telegram:tg-main'
const WEBHOOK_URL = 'https://relay.example.invalid/wh/secret-hook-99'
const SSH_SERVER = 'prod-ssh-internal-01'
const RAW_ERR = `API error with bearer ${SECRET_TOKEN} at /home/user/.ssh/id_rsa`
const ROLE_HASH = 'a'.repeat(64)
const TINY_PNG_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='

export async function verifyLiveBots(BotsService) {
  const registeredProject = path.resolve('registered-bot-project')
  const secondProject = path.resolve('second-bot-project')
  const extraFolder = path.resolve('authorized-extra-folder')
  const calls = []
  let scopeAsk
  const emitted = []
  let failList = false
  let groupsUnknownMethod = false
  let botGroupsState = {
    groups: [{ id: 'grp_ops', name: 'Ops', order: 0 }],
    members: { bot_alpha: 'grp_ops' },
  }
  let nextGroupSeq = 1
  let handleTakenError = false
  let roleConflictError = false
  let proposalAlreadyAnswered = false

  const makeBotView = (overrides = {}) => ({
    id: 'bot_alpha',
    name: 'Release Shepherd',
    handle: 'release-shepherd',
    description: 'Coordinates releases safely.',
    avatar: { kind: 'preset', preset: 'fox', palette: 'fox' },
    agentId: 'codex',
    model: 'gpt-5.2-codex',
    effort: 'medium',
    grants: [
      {
        kind: 'project',
        hostId: null,
        path: registeredProject,
        name: 'registered-bot-project',
        level: 'read',
      },
      {
        kind: 'ssh',
        serverId: SSH_SERVER,
        name: 'Prod Box',
        level: 'read',
      },
      {
        kind: 'folder',
        hostId: null,
        path: extraFolder,
        name: 'extra',
        level: 'read',
      },
    ],
    limits: {
      maxConcurrent: 2,
      maxDaily: 10,
      timeLimitMinutes: 30,
      maxUnattendedRounds: 3,
      inactivityLimitMinutes: 15,
    },
    notify: { waiting: true, done: false, failed: true },
    collab: { acceptHandoffs: true, private: false, exceptions: [] },
    showWorkInProjects: true,
    syncMode: 'single_host',
    channels: {
      [CHANNEL_KEY]: {
        enabled: true,
        replyMode: 'auto',
        scope: ['org/private-repo'],
      },
    },
    webhooks: [
      {
        id: 'wh_1234567890abcdef',
        name: 'Deploy hook',
        instruction: `Secret hook ${SECRET_TOKEN}`,
        maxLevel: 'read',
        callbackUrl: WEBHOOK_URL,
        enabled: true,
        authMode: 'token',
        createdAt: 100,
        secretAt: 100,
      },
    ],
    webhookBaseUrl: WEBHOOK_URL,
    webhookDeliveries: [
      { id: 'del_1', webhookId: 'wh_1234567890abcdef', at: 200, status: 'accepted' },
    ],
    channelReplies: [
      {
        id: 'rep_1',
        chatId: 'chat_chan',
        sessionId: 'sess_chan',
        entryId: 'e1',
        channelKey: CHANNEL_KEY,
        chatTitle: 'Secret Ops Group',
        createdAt: 200,
      },
    ],
    pausedCalls: [
      {
        id: 'pc_1',
        at: 200,
        source: 'channel',
        channelKey: CHANNEL_KEY,
        title: 'Telegram',
        chatTitle: 'Ops',
        text: SECRET_TOKEN,
      },
    ],
    paused: false,
    mainSessionId: 'sess_bot_main_1',
    defaultChatId: 'chat_main_1',
    chats: [
      {
        id: 'chat_main_1',
        kind: 'main',
        sessionId: 'sess_bot_main_1',
        title: 'Release check',
        archived: false,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_100_000,
      },
      {
        id: 'chat_user_2',
        kind: 'user',
        sessionId: null,
        title: '',
        archived: false,
        createdAt: 1_700_000_200_000,
        updatedAt: 1_700_000_200_000,
      },
      {
        id: 'chat_chan_1',
        kind: 'channel',
        sessionId: 'sess_chan_secret',
        title: 'Secret Telegram Group',
        archived: false,
        createdAt: 1_700_000_300_000,
        updatedAt: 1_700_000_300_000,
        channel: {
          channelKey: CHANNEL_KEY,
          connectionId: 'conn_secret',
          chatId: '-100999999',
          chatTitle: 'Secret Telegram Group',
        },
      },
    ],
    chatLevel: 'read',
    chatPage: {
      open: { total: 4, before: { at: 1_700_000_000_000, id: 'chat_main_1' } },
      archived: { total: 1, before: null },
      removed: [],
    },
    grantHolds: [{ kind: 'ssh', serverId: SSH_SERVER, was: 'read' }],
    roleMarkdown: 'You coordinate releases without force-pushing.',
    roleHash: ROLE_HASH,
    roleChangedAt: 1_700_000_050_000,
    authorizedHosts: [],
    unassignedTargetPolicy: 'ask',
    targetMode: 'local',
    targets: [],
    scope: 'read',
    status: 'idle',
    unread: false,
    activeCount: 1,
    needsYouCount: 0,
    pendingHostCount: 0,
    todayCount: 3,
    memoryCount: 4,
    lastActivityAt: 1_700_000_500_000,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_500_000,
    ...overrides,
  })

  const makeRequest = (overrides = {}) => ({
    id: 'req_1',
    botId: 'bot_alpha',
    title: 'Run release smoke tests',
    prompt: `Internal prompt ${SECRET_TOKEN}`,
    source: {
      kind: 'channel',
      channelKey: CHANNEL_KEY,
      channelTitle: 'Telegram',
      deliveryId: 'delivery-secret-id',
      chatId: '-100999999',
      senderLabel: 'private-owner@example.com',
      externalUrl: WEBHOOK_URL,
      asked: SECRET_TOKEN,
    },
    targetHostId: null,
    targetHostName: 'This computer',
    targetPlatform: 'win32',
    projectPath: registeredProject,
    projectName: 'registered-bot-project',
    agentId: 'codex',
    model: 'gpt-5.2-codex',
    scope: 'read',
    level: 'read',
    worktree: false,
    branch: null,
    sessionId: 'sess_bot_work_1',
    status: 'failed',
    summary: 'Smoke test finished with auth failure',
    error: RAW_ERR,
    dedupKey: null,
    createdAt: 1_700_000_400_000,
    updatedAt: 1_700_000_450_000,
    startedAt: 1_700_000_410_000,
    endedAt: 1_700_000_450_000,
    archivedAt: null,
    ...overrides,
  })

  let botStore = new Map([['bot_alpha', makeBotView()]])
  let reqStore = new Map([['req_1', makeRequest()]])
  // Simulates older chats stored only in bots.db (omitted from bots.get()/bots.list() newest window).
  const olderChatsByBot = new Map([
    [
      'bot_alpha',
      [
        {
          id: 'chat_older_1',
          kind: 'user',
          sessionId: 'sess_older_1',
          title: 'Older chat',
          archived: false,
          createdAt: 1_699_999_000_000,
          updatedAt: 1_699_999_500_000,
        },
        {
          id: 'chat_older_arch_1',
          kind: 'user',
          sessionId: 'sess_older_arch_1',
          title: 'Older archived chat',
          archived: true,
          createdAt: 1_699_998_000_000,
          updatedAt: 1_699_998_500_000,
        },
        {
          id: 'chat_chan_older',
          kind: 'channel',
          sessionId: 'sess_chan_secret_2',
          title: 'Secret Older Channel',
          archived: false,
          createdAt: 1_699_999_000_000,
          updatedAt: 1_699_999_500_000,
        },
      ],
    ],
  ])
  const findAnyChat = (botId, chatId) => {
    const current = botStore.get(botId)
    const inView = current?.chats?.find((c) => c.id === chatId)
    if (inView) return { chat: inView, older: false }
    const inOlder = (olderChatsByBot.get(botId) ?? []).find((c) => c.id === chatId)
    return inOlder ? { chat: inOlder, older: true } : null
  }
  const updateAnyChat = (botId, chatId, mutate) => {
    const current = botStore.get(botId)
    if (!current) throw makePortError('not_found', 'not_found')
    const olderList = olderChatsByBot.get(botId) ?? []
    const olderIdx = olderList.findIndex((c) => c.id === chatId)
    if (olderIdx >= 0) {
      const updatedChat = mutate(olderList[olderIdx])
      olderList.splice(olderIdx, 1)
      olderChatsByBot.set(botId, olderList)
      // Host BotChatViews.noteChanged brings the modified older chat into the returned view.
      return { ...current, chats: [...current.chats, updatedChat] }
    }
    if (!current.chats.some((c) => c.id === chatId)) {
      throw makePortError('not_found', 'not_found')
    }
    return {
      ...current,
      chats: current.chats.map((c) => (c.id === chatId ? mutate(c) : c)),
    }
  }

  const makePortError = (code, reason) => {
    const err = new Error(RAW_ERR)
    err.name = 'PortRequestError'
    err.code = code
    err.data = reason ? { reason } : undefined
    return err
  }

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'bots.list':
            if (failList) throw new Error(RAW_ERR)
            return {
              bots: [
                ...botStore.values(),
                makeBotView({ id: 'bot_fake', agentId: 'fake-agent', handle: 'fake-bot' }),
              ],
              requests: [
                ...reqStore.values(),
                makeRequest({ id: 'req_orphan', botId: 'bot_unknown' }),
              ],
              olderRequests: {
                bot_alpha: { at: 1_700_000_400_000, id: 'req_1' },
                bot_unknown: { at: 1_700_000_400_000, id: 'req_orphan' },
              },
              channels: [
                {
                  channelKey: CHANNEL_KEY,
                  pluginId: 'telegram',
                  pluginName: 'telegram',
                  pluginTitle: 'Telegram',
                  pluginIcon: null,
                  channelId: 'tg-main',
                  title: { en: 'Telegram' },
                  shortLabel: 'TG',
                  capabilities: {},
                  howToAsk: '@bot',
                  missingRequiredSettings: [],
                  config: {
                    enabled: true,
                    defaultBotId: 'bot_alpha',
                    ownerIds: ['owner-secret-123'],
                    allowGroupMention: false,
                    allowedChatIds: ['-100999999'],
                  },
                  state: 'connected',
                  detail: SECRET_TOKEN,
                  connectedAt: 100,
                  pairingCode: { code: '123456', expiresAt: 999999 },
                },
              ],
            }
          case 'bots.get': {
            const bot = botStore.get(params.botId)
            if (!bot) throw makePortError('not_found', 'not_found')
            return bot
          }
          case 'agents.options':
            return [
              {
                agentId: 'codex',
                config: [
                  {
                    id: 'model',
                    name: 'Model',
                    category: 'model',
                    type: 'select',
                    value: 'gpt-5.2-codex',
                    choices: [
                      { value: 'gpt-5.2-codex', name: 'GPT-5.2 Codex' },
                      { value: 'gpt-5.3-codex', name: 'GPT-5.3 Codex' },
                    ],
                  },
                  {
                    id: 'effort',
                    name: 'Reasoning',
                    category: 'thought_level',
                    type: 'select',
                    value: 'medium',
                    choices: [
                      { value: 'low', name: 'Low' },
                      { value: 'medium', name: 'Medium' },
                      { value: 'high', name: 'High' },
                    ],
                  },
                ],
                levels: {
                  'gpt-5.3-codex': {
                    id: 'effort',
                    name: 'Reasoning',
                    category: 'thought_level',
                    type: 'select',
                    value: 'high',
                    choices: [
                      { value: 'medium', name: 'Medium' },
                      { value: 'high', name: 'High' },
                      { value: 'xhigh', name: 'Extra High' },
                    ],
                  },
                },
                remembered: {},
                observedAt: 100,
              },
              {
                agentId: 'fake-agent',
                config: [],
                levels: {},
                remembered: {},
                observedAt: 100,
              },
            ]
          case 'bots.checkFolder':
            if (params.path === '/etc/shadow') {
              return { ok: false, code: 'system_directory', reason: 'System folder' }
            }
            return { ok: true, path: params.path, name: path.basename(params.path) }
          case 'bots.create': {
            if (handleTakenError) {
              throw makePortError('conflict', 'handle_taken')
            }
            const created = makeBotView({
              id: 'bot_created',
              name: params.name,
              handle: params.handle,
              description: params.description ?? '',
              agentId: params.agentId,
              model: params.model ?? null,
              effort: params.effort ?? null,
              avatar: params.avatar,
              grants: params.grants ?? [],
              chatLevel: params.chatLevel,
              limits: {
                maxConcurrent: params.limits?.maxConcurrent ?? null,
                maxDaily: params.limits?.maxDaily ?? null,
                timeLimitMinutes: params.limits?.timeLimitMinutes ?? null,
                maxUnattendedRounds: params.limits?.maxUnattendedRounds ?? null,
                inactivityLimitMinutes: params.limits?.inactivityLimitMinutes ?? null,
              },
              showWorkInProjects: params.showWorkInProjects === true,
              syncMode: params.syncMode ?? 'single_host',
              ...(params.createdBy ? { createdBy: params.createdBy } : {}),
              roleMarkdown: params.roleMarkdown ?? '',
              chats: [],
              mainSessionId: null,
              defaultChatId: null,
              activeCount: 0,
              todayCount: 0,
              memoryCount: 0,
            })
            botStore.set(created.id, created)
            return created
          }
          case 'bots.answerChange': {
            if (proposalAlreadyAnswered) {
              throw makePortError('not_found', 'already_answered')
            }
            return undefined
          }
          case 'attachments.add': {
            const src = params.source
            const name =
              'name' in src
                ? src.name
                : 'filePath' in src
                  ? path.basename(src.filePath)
                  : path.basename(src.folderPath)
            const type = 'bytes' in src ? 'image' : 'folderPath' in src ? 'folder' : 'file'
            return {
              id: `att_${calls.length}`,
              type,
              name,
              uri: null,
              mimeType: 'mimeType' in src ? src.mimeType : null,
              size: 'bytes' in src ? src.bytes.byteLength : 128,
              sent: null,
              thumb: null,
              blob: null,
            }
          }
          case 'sessions.cancel':
          case 'permissions.respond':
          case 'sessions.setBotWorkVisibility':
            return undefined
          case 'bots.deliveryAction': {
            const req =
              reqStore.get(params.requestId) ??
              makeRequest({ id: params.requestId, botId: 'bot_alpha', status: 'delivered' })
            const updated = { ...req, status: 'delivered', updatedAt: Date.now() }
            reqStore.set(updated.id, updated)
            return updated
          }
          case 'bots.update': {
            if (roleConflictError) {
              throw makePortError('conflict', 'role_conflict')
            }
            const current = botStore.get(params.botId)
            if (!current) throw makePortError('not_found', 'not_found')
            const updated = {
              ...current,
              ...(params.changes.name !== undefined ? { name: params.changes.name } : {}),
              ...(params.changes.handle !== undefined ? { handle: params.changes.handle } : {}),
              ...(params.changes.description !== undefined
                ? { description: params.changes.description }
                : {}),
              ...(params.changes.avatar !== undefined ? { avatar: params.changes.avatar } : {}),
              ...(params.changes.agentId !== undefined ? { agentId: params.changes.agentId } : {}),
              ...(params.changes.model !== undefined ? { model: params.changes.model } : {}),
              ...(params.changes.effort !== undefined ? { effort: params.changes.effort } : {}),
              ...(params.changes.grants !== undefined ? { grants: params.changes.grants } : {}),
              ...(params.changes.chatLevel !== undefined
                ? { chatLevel: params.changes.chatLevel ?? undefined }
                : {}),
              ...(params.changes.limits !== undefined
                ? { limits: { ...current.limits, ...params.changes.limits } }
                : {}),
              ...(params.changes.notify !== undefined
                ? { notify: { ...current.notify, ...params.changes.notify } }
                : {}),
              ...(params.changes.collab !== undefined
                ? { collab: { ...current.collab, ...params.changes.collab } }
                : {}),
              ...(params.changes.showWorkInProjects !== undefined
                ? { showWorkInProjects: params.changes.showWorkInProjects }
                : {}),
              ...(params.changes.syncMode !== undefined
                ? { syncMode: params.changes.syncMode }
                : {}),
              ...(params.changes.roleMarkdown !== undefined
                ? { roleMarkdown: params.changes.roleMarkdown }
                : {}),
              ...(params.changes.paused !== undefined ? { paused: params.changes.paused } : {}),
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.delete': {
            if (!botStore.has(params.botId)) throw makePortError('not_found', 'not_found')
            botStore.delete(params.botId)
            return undefined
          }
          case 'bots.setPaused': {
            const current = botStore.get(params.botId)
            if (!current) throw makePortError('not_found', 'not_found')
            const updated = {
              ...current,
              paused: params.paused,
              status: params.paused ? 'paused' : 'idle',
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.newChat': {
            const current = botStore.get(params.botId)
            const newId = current.chats.some((c) => c.id === 'chat_user_new')
              ? `chat_user_new_${current.chats.length}`
              : 'chat_user_new'
            const newChat = {
              id: newId,
              kind: 'user',
              sessionId: null,
              title: '',
              archived: false,
              createdAt: 1_700_000_600_000,
              updatedAt: 1_700_000_600_000,
            }
            const updated = { ...current, chats: [...current.chats, newChat] }
            botStore.set(updated.id, updated)
            return { chatId: newChat.id, bot: updated }
          }
          case 'bots.renameChat': {
            const updated = updateAnyChat(params.botId, params.chatId, (c) => ({
              ...c,
              title: params.title,
            }))
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.archiveChat': {
            const current = botStore.get(params.botId)
            if (!current) throw makePortError('not_found', 'not_found')
            const found = findAnyChat(params.botId, params.chatId)
            if (!found) throw makePortError('not_found', 'not_found')
            const wasDefault = current.defaultChatId === params.chatId
            const isEmpty = !found.chat.sessionId
            let updated
            if (isEmpty) {
              // Matches upstream BotManager.archiveChat: blank chats without messages are deleted.
              const olderList = olderChatsByBot.get(params.botId) ?? []
              olderChatsByBot.set(
                params.botId,
                olderList.filter((c) => c.id !== params.chatId),
              )
              const remaining = current.chats.filter((c) => c.id !== params.chatId)
              const nextDefault = wasDefault
                ? remaining.find((c) => !c.archived && c.kind !== 'channel')
                : null
              updated = {
                ...current,
                chats: remaining,
                ...(current.chatPage
                  ? {
                      chatPage: {
                        ...current.chatPage,
                        removed: [...(current.chatPage.removed ?? []), params.chatId],
                      },
                    }
                  : {}),
                ...(wasDefault
                  ? {
                      defaultChatId: nextDefault?.id ?? null,
                      mainSessionId: nextDefault?.sessionId ?? null,
                    }
                  : {}),
              }
            } else {
              const withArch = updateAnyChat(params.botId, params.chatId, (c) => ({
                ...c,
                archived: true,
              }))
              const nextDefault = wasDefault
                ? withArch.chats.find((c) => !c.archived && c.kind !== 'channel')
                : null
              updated = {
                ...withArch,
                ...(wasDefault
                  ? {
                      defaultChatId: nextDefault?.id ?? null,
                      mainSessionId: nextDefault?.sessionId ?? null,
                    }
                  : {}),
              }
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.restoreChat': {
            const updated = updateAnyChat(params.botId, params.chatId, (c) => ({
              ...c,
              archived: false,
            }))
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.deleteChat': {
            const current = botStore.get(params.botId)
            if (!current) throw makePortError('not_found', 'not_found')
            const found = findAnyChat(params.botId, params.chatId)
            if (!found) throw makePortError('not_found', 'not_found')
            const olderList = olderChatsByBot.get(params.botId) ?? []
            olderChatsByBot.set(
              params.botId,
              olderList.filter((c) => c.id !== params.chatId),
            )
            const updated = {
              ...current,
              chats: current.chats.filter((c) => c.id !== params.chatId),
              ...(current.chatPage
                ? {
                    chatPage: {
                      ...current.chatPage,
                      removed: [...(current.chatPage.removed ?? []), params.chatId],
                    },
                  }
                : {}),
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.setDefaultChat': {
            const current = botStore.get(params.botId)
            if (!current) throw makePortError('not_found', 'not_found')
            const found = findAnyChat(params.botId, params.chatId)
            if (!found) throw makePortError('not_found', 'not_found')
            if (found.chat.archived) throw makePortError('conflict', 'conflict')
            if (found.chat.kind === 'channel') throw makePortError('forbidden', 'forbidden')
            const withChat = updateAnyChat(params.botId, params.chatId, (c) => c)
            const updated = {
              ...withChat,
              defaultChatId: params.chatId,
              mainSessionId: found.chat.sessionId ?? null,
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.setChatLevel': {
            const updated = updateAnyChat(params.botId, params.chatId, (c) => ({
              ...c,
              level: params.level,
            }))
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.sendMain': {
            const current = botStore.get(params.botId)
            const updated = {
              ...current,
              status: 'running',
              mainSessionId: 'sess_bot_main_1',
            }
            botStore.set(updated.id, updated)
            return { sessionId: 'sess_bot_main_1', bot: updated }
          }
          case 'bots.sendChat': {
            const found = findAnyChat(params.botId, params.chatId)
            if (!found) throw makePortError('not_found', 'not_found')
            const nextSessionId = found.chat.sessionId ?? 'sess_bot_user_2'
            const updated = updateAnyChat(params.botId, params.chatId, (c) => ({
              ...c,
              sessionId: nextSessionId,
            }))
            botStore.set(updated.id, updated)
            return { sessionId: nextSessionId, bot: updated }
          }
          case 'bots.cancelRequest': {
            const current =
              reqStore.get(params.requestId) ??
              makeRequest({ id: params.requestId, botId: 'bot_alpha', status: 'running' })
            const updated = { ...current, status: 'cancelled' }
            reqStore.set(updated.id, updated)
            return updated
          }
          case 'bots.retryPending': {
            const current =
              reqStore.get(params.requestId) ??
              makeRequest({ id: params.requestId, botId: 'bot_alpha', status: 'waiting_host' })
            const updated = { ...current, status: 'queued' }
            reqStore.set(updated.id, updated)
            return updated
          }
          case 'bots.moveToFront': {
            const current =
              reqStore.get(params.requestId) ??
              makeRequest({ id: params.requestId, botId: 'bot_alpha', status: 'queued' })
            const updated = { ...current, status: 'queued', updatedAt: current.updatedAt + 1 }
            reqStore.set(updated.id, updated)
            return updated
          }
          case 'bots.archiveDone':
            return { archived: 1 }
          case 'bots.export':
            return {
              fileName: 'release-shepherd.zip',
              bytes: new Uint8Array([80, 75, 3, 4, 1, 2, 3, 4]).buffer,
            }
          case 'sessions.answerBotTargetAccess': {
            const targetBot = [...botStore.values()].find((b) =>
              (b.grantAsks ?? []).some((a) => a.entryId === params.entryId),
            )
            if (targetBot) {
              botStore.set(targetBot.id, {
                ...targetBot,
                grantAsks: (targetBot.grantAsks ?? []).filter((a) => a.entryId !== params.entryId),
              })
            }
            return undefined
          }
          case 'sessions.answerBotSshAccess': {
            const targetBot = [...botStore.values()].find((b) =>
              (b.grantAsks ?? []).some((a) => a.entryId === params.entryId),
            )
            if (targetBot) {
              botStore.set(targetBot.id, {
                ...targetBot,
                grantAsks: (targetBot.grantAsks ?? []).filter((a) => a.entryId !== params.entryId),
              })
            }
            return undefined
          }
          case 'bots.show':
            return undefined
          case 'bots.chats': {
            const current = botStore.get(params.botId)
            const pool = [...(current?.chats ?? []), ...(olderChatsByBot.get(params.botId) ?? [])]
            if (params.chatId !== undefined) {
              const found = pool.find((c) => c.id === params.chatId)
              return { chats: found ? [found] : [], before: null }
            }
            if (params.sessionId !== undefined) {
              const found = pool.find((c) => c.sessionId === params.sessionId)
              return { chats: found ? [found] : [], before: null }
            }
            const older = (olderChatsByBot.get(params.botId) ?? []).filter(
              (c) => c.archived === (params.archived === true),
            )
            return { chats: older, before: null }
          }
          case 'bots.archiveRequests':
          case 'bots.unarchiveRequests':
            assert.deepEqual(params, { requestIds: ['req_1'] })
            return {
              requests: [
                makeRequest({ archivedAt: method === 'bots.archiveRequests' ? 100 : null }),
              ],
            }
          case 'bots.deleteRequests':
            assert.deepEqual(params, { requestIds: ['req_older_1'] })
            return { deletedRequestIds: params.requestIds, deletedSessionIds: [] }
          case 'bots.copyAsMySession':
            assert.deepEqual(params, { sessionId: 'sess_bot_work_1' })
            return { session: { id: 'copied-work', title: 'QA' }, hostId: null }
          case 'bots.requests':
            return {
              requests: [makeRequest({ id: 'req_older_1', title: 'Older release check' })],
              before: null,
            }
          case 'bots.keptWork':
            return { sessions: 3, projects: ['registered-bot-project', 'second-bot-project'] }
          case 'bots.grantConfirm': {
            const current = botStore.get(params.botId)
            const updated = { ...current, grantHolds: [] }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.workspaceReveal':
            return { ok: true }
          case 'bots.listTargets':
            return {
              targets: [
                {
                  hostId: null,
                  name: 'This Mac',
                  platform: 'darwin',
                  online: true,
                  self: true,
                  projects: [
                    { path: registeredProject, name: 'registered-bot-project' },
                    { path: secondProject, name: 'second-bot-project' },
                  ],
                },
                {
                  hostId: 'host_remote_1',
                  name: 'Linux DevBox',
                  platform: 'linux',
                  online: true,
                  self: false,
                  projects: [{ path: '/srv/remote-app', name: 'remote-app' }],
                },
                {
                  hostId: 'host_offline_1',
                  name: 'Offline Box',
                  platform: 'linux',
                  online: false,
                  self: false,
                  projects: [],
                },
              ],
            }
          case 'mcp.status':
            return {
              servers: [
                {
                  name: 'kettu',
                  title: 'Kettu',
                  builtIn: true,
                  running: true,
                  error: null,
                  tools: [
                    {
                      name: 'list_sessions',
                      description: 'List sessions',
                      group: 'sessions',
                      asks: false,
                      readOnly: true,
                    },
                  ],
                },
              ],
              places: [],
            }
          case 'market.mcpInsight':
            return [
              {
                serverId: 'linear',
                state: { state: 'running', instances: 1 },
                tools: [
                  {
                    name: 'get_issue',
                    summary: 'Read an issue',
                    bytes: 120,
                    tags: ['read-only'],
                    off: false,
                  },
                  {
                    name: 'create_issue',
                    summary: 'Create an issue',
                    bytes: 180,
                    tags: ['changes'],
                    off: false,
                  },
                ],
                agents: [],
                changes: null,
              },
            ]
          case 'bots.moveHome': {
            botStore.delete(params.botId)
            return undefined
          }
          case 'bots.resetMain': {
            const current = botStore.get(params.botId)
            const updated = { ...current, mainSessionId: null }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.prepareChat':
            return {
              preparedId: 'prep_1',
              commands: [
                { name: 'review', description: 'Review current changes' },
                { name: 'test', description: 'Run project tests' },
              ],
            }
          case 'bots.discardPrepared':
            return undefined
          case 'bots.listCommands':
            return {
              commands: [{ name: 'review', description: 'Review current changes' }],
            }
          case 'bots.dispatch': {
            const created = makeRequest({
              id: 'req_dispatched_1',
              botId: params.botId,
              title: params.title,
              status: 'queued',
              sourceKind: 'main',
              projectName: path.basename(params.projectPath),
              targetHostId: params.targetHostId,
            })
            reqStore.set(created.id, created)
            return created
          }
          case 'bots.dismissIdle':
            return { dismissed: params.botIds.length }
          case 'bots.spaceList':
            return {
              totalBytes: 42,
              notes: [{ name: 'plan.md', path: 'notes/plan.md', kind: 'file', size: 42 }],
              inbox: [],
              temp: [],
            }
          case 'bots.uploadAvatar': {
            const current = botStore.get(params.botId)
            const updated = {
              ...current,
              avatar: {
                kind: 'image',
                file: 'avatar.webp',
                ...(params.crop ? { crop: params.crop } : {}),
              },
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.readAvatar':
            if (params.file === 'pack-cat-working.svg') {
              return {
                dataUrl: `data:image/svg+xml;base64,${Buffer.from(
                  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="24" fill="currentColor"/></svg>',
                  'utf8',
                ).toString('base64')}`,
              }
            }
            return { dataUrl: `data:image/png;base64,${TINY_PNG_B64}` }
          case 'avatarPacks.list':
            return {
              packs: [
                {
                  id: 'origami-plus',
                  name: 'Origami Plus',
                  description: 'Extra animals',
                  version: '1.0.0',
                  source: { kind: 'local', path: '/secret/local/path' },
                  avatars: [
                    {
                      id: 'cat',
                      name: 'Cat',
                      mode: 'tinted',
                      defaultPalette: 'amber',
                      states: { idle: 'cat.svg', working: 'cat-working.svg' },
                    },
                  ],
                  states: ['idle', 'working'],
                  modes: ['tinted'],
                  installedAt: 100,
                  previews: {
                    cat: `data:image/svg+xml;base64,${Buffer.from(
                      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" fill="currentColor"/></svg>',
                      'utf8',
                    ).toString('base64')}`,
                  },
                },
              ],
            }
          case 'bots.applyPackAvatar': {
            const current = botStore.get(params.botId)
            const updated = {
              ...current,
              avatar: {
                kind: 'pack',
                packId: params.packId,
                avatarId: params.avatarId,
                mode: params.bundle?.mode ?? 'tinted',
                palette: params.palette ?? 'fox',
                file: 'pack-cat.png',
                stateFiles: {
                  idle: 'pack-cat.png',
                  working: 'pack-cat-working.svg',
                },
              },
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'sessions.snapshot': {
            const isWork = params.sessionId === 'sess_bot_work_1'
            return {
              session: {
                id: params.sessionId,
                agentId: 'codex',
                projectPath: registeredProject,
                acpSessionId: null,
                status: 'ready',
                title: 'Bot session',
                config: [],
                commands: [],
                usage: null,
                error: null,
                turnStartedAt: null,
                turnStartUsed: null,
                createdAt: 100,
                updatedAt: 200,
                parentId: null,
                origin: isWork ? 'bot_work' : 'bot_main',
                subagent: null,
                routine: null,
                bot: { botId: 'bot_alpha', role: isWork ? 'work' : 'main' },
                queue: [],
                queuePaused: false,
              },
              entries: [
                ...(scopeAsk ? [scopeAsk] : []),
                ...(botStore
                  .get('bot_alpha')
                  ?.grantAsks?.some((a) => a.entryId === 'entry_target_ask_1')
                  ? [
                      {
                        kind: 'bot_target_access',
                        id: 'entry_target_ask_1',
                        requestedProjectPath: registeredProject,
                        level: 'write',
                      },
                    ]
                  : []),
                {
                  kind: 'user',
                  id: 'u1',
                  content: [{ type: 'text', text: 'Check release status' }],
                  at: 101,
                },
                {
                  kind: 'user',
                  id: 'u_internal',
                  kettu: true,
                  content: [{ type: 'text', text: SECRET_TOKEN }],
                },
                {
                  kind: 'tool',
                  id: 't1',
                  title: 'Run tests',
                  status: 'completed',
                  toolKind: 'command',
                  rawInput: SECRET_TOKEN,
                  locations: [],
                },
                {
                  kind: 'agent',
                  id: 'a1',
                  markdown: 'All checks look green.',
                  attachments: [],
                  streaming: false,
                  at: 105,
                },
                {
                  kind: 'notice',
                  id: 'err1',
                  severity: 'error',
                  cause: 'turn_failed',
                  title: RAW_ERR,
                  description: RAW_ERR,
                },
              ],
              seq: 1,
              older: null,
              plan: null,
            }
          }
          case 'bots.groups':
            if (groupsUnknownMethod) throw makePortError('unknown_method')
            return {
              groups: botGroupsState.groups.map((g) => ({ ...g })),
              members: { ...botGroupsState.members },
            }
          case 'bots.createGroup': {
            if (groupsUnknownMethod) throw makePortError('unknown_method')
            const id = `grp_new_${nextGroupSeq++}`
            const group = { id, name: params.name, order: botGroupsState.groups.length }
            botGroupsState.groups.push(group)
            for (const botId of params.botIds ?? []) {
              if (botStore.has(botId)) botGroupsState.members[botId] = id
            }
            return { ...group }
          }
          case 'bots.renameGroup': {
            if (groupsUnknownMethod) throw makePortError('unknown_method')
            const found = botGroupsState.groups.find((g) => g.id === params.id)
            if (!found) throw makePortError('not_found', 'not_found')
            found.name = params.name
            return { ...found }
          }
          case 'bots.deleteGroup': {
            if (groupsUnknownMethod) throw makePortError('unknown_method')
            const idx = botGroupsState.groups.findIndex((g) => g.id === params.id)
            if (idx < 0) throw makePortError('not_found', 'not_found')
            botGroupsState.groups.splice(idx, 1)
            botGroupsState.groups = botGroupsState.groups.map((g, order) => ({ ...g, order }))
            for (const [bid, gid] of Object.entries(botGroupsState.members)) {
              if (gid === params.id) delete botGroupsState.members[bid]
            }
            return undefined
          }
          case 'bots.reorderGroups': {
            if (groupsUnknownMethod) throw makePortError('unknown_method')
            const byId = new Map(botGroupsState.groups.map((g) => [g.id, g]))
            const reordered = []
            for (const id of params.ids) {
              const g = byId.get(id)
              if (g) {
                reordered.push(g)
                byId.delete(id)
              }
            }
            for (const g of byId.values()) reordered.push(g)
            botGroupsState.groups = reordered.map((g, order) => ({ ...g, order }))
            return botGroupsState.groups.map((g) => ({ ...g }))
          }
          case 'bots.setGroup': {
            if (groupsUnknownMethod) throw makePortError('unknown_method')
            if (!botStore.has(params.botId)) throw makePortError('not_found', 'not_found')
            if (
              params.groupId !== null &&
              !botGroupsState.groups.some((g) => g.id === params.groupId)
            ) {
              throw makePortError('not_found', 'not_found')
            }
            if (params.groupId === null) delete botGroupsState.members[params.botId]
            else botGroupsState.members[params.botId] = params.groupId
            return undefined
          }
          default:
            throw new Error('Unexpected host method: ' + method)
        }
      },
    },
    project(p) {
      if (p === registeredProject || p === secondProject) return p
      const err = new Error('project_unavailable')
      err.name = 'PreviewError'
      err.code = 'project_unavailable'
      throw err
    },
    session() {
      throw new Error('BotsService must not require a bound chat session')
    },
    emit(id, data) {
      const serialized = JSON.stringify(data)
      assert.ok(!serialized.includes(SECRET_TOKEN), 'Emitted event leaked secret')
      assert.ok(!serialized.includes(CHANNEL_KEY), 'Emitted event leaked channelKey')
      assert.ok(!serialized.includes(WEBHOOK_URL), 'Emitted event leaked webhook URL')
      assert.ok(!serialized.includes('-100999999'), 'Emitted event leaked external chatId')
      assert.ok(!serialized.includes('owner-secret-123'), 'Emitted event leaked ownerIds')
      assert.ok(!serialized.includes('123456'), 'Emitted event leaked pairing code')
      assert.ok(!serialized.includes('654321'), 'Emitted event leaked connection pairing code')
      assert.ok(!serialized.includes('@secret_bot'), 'Emitted event leaked channel identity')
      emitted.push({ id, data })
    },
  }

  {
    let generation = 5
    let listener
    const updates = []
    const hub = {
      list: () => (generation === null ? [] : [{ id: 'studio', name: 'Studio Mac', online: true }]),
      settingsGeneration: () => generation,
      workspacePort: () => ({
        generation,
        port: {
          request: async (method) => {
            assert.equal(method, 'bots.list')
            return { bots: [makeBotView({ id: 'remote_bot' })] }
          },
        },
      }),
      subscribe(fn) {
        listener = fn
        return () => {
          listener = undefined
        }
      },
    }
    const scoped = new BotsService({ ...ctx, emit: (_id, data) => updates.push(data) }, false, {
      mentionHub: hub,
    })
    await scoped.handle(0, 990, { action: 'list' })
    await new Promise((resolve) => setImmediate(resolve))
    const target = updates.at(-1).bots[0]
    assert.equal(target.id, 'kettu-host:studio:remote_bot')
    assert.match(target.name, /Studio Mac/)
    generation = 6
    await assert.rejects(
      scoped.handle(0, 991, { action: 'mention.handoff', botId: target.id, body: 'Review' }),
      { code: 'agent_unavailable' },
    )
    generation = null
    listener({ type: 'closed', hostId: 'studio' })
    assert.deepEqual(updates.at(-1).bots, [])
    await scoped.close()
    assert.equal(listener, undefined)
    calls.length = 0
  }
  const service = new BotsService(ctx, false, {
    listSshServers: async () => [
      {
        id: SSH_SERVER,
        alias: 'Prod Box',
        host: '10.0.0.5',
        port: 22,
        username: 'deploy',
        tier: 'production',
        remoteOs: 'linux',
      },
      {
        id: 'ssh-srv-staging',
        alias: 'Staging Box',
        host: '10.0.0.8',
        port: 22,
        username: 'ops',
        tier: 'standard',
        remoteOs: 'linux',
      },
    ],
  })

  // 1. Strict request whitelist validation — invalid inputs must never hit host port.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'dispatch', botId: 'bot_alpha' }, 'project_unavailable'],
    [{ action: 'channelsList' }, 'unsupported_op'],
    [{ action: 'channelSettings', operation: 'list', botId: 'bot_alpha' }, 'operation_restricted'],
    [{ action: 'cancelBotPairing', botId: 'bot_alpha', revision: 1 }, 'operation_restricted'],
    [
      { action: 'renameChat', botId: 'bot_alpha', chatId: 'chat_main_1', title: '   ' },
      'invalid_request',
    ],
    [{ action: 'list', extra: true }, 'unexpected_field'],
    [{ action: 'get', botId: 'bad\u0000id' }, 'invalid_request'],
    [
      {
        action: 'create',
        name: 'Bad Level',
        handle: 'bad-level',
        agentId: 'codex',
        chatLevel: 'superadmin',
      },
      'invalid_request',
    ],
    [
      {
        action: 'create',
        name: 'Unregistered Path',
        handle: 'bad-path',
        agentId: 'codex',
        projectGrants: [{ path: '/etc/shadow', level: 'read' }],
      },
      'project_unavailable',
    ],
    [
      {
        action: 'create',
        name: 'Bad MCP Wildcard',
        handle: 'bad-mcp',
        agentId: 'codex',
        mcpToolGrants: [{ server: 'linear', tool: '*' }],
      },
      'invalid_request',
    ],
    [
      {
        action: 'create',
        name: 'Fake Agent',
        handle: 'fake-ag',
        agentId: 'fake-agent',
      },
      'invalid_request',
    ],
    [
      {
        action: 'create',
        name: 'Inject Channels',
        handle: 'chan-bad',
        agentId: 'codex',
        channels: {},
      },
      'unexpected_field',
    ],
    [{ action: 'sendChat', botId: 'bot_alpha', text: '   ' }, 'empty_text'],
    [{ action: 'sendChat', botId: 'bot_alpha', text: 'a'.repeat(32_769) }, 'text_too_long'],
    [{ action: 'setPaused', botId: 'bot_alpha', paused: 'yes' }, 'invalid_request'],
    [{ action: 'update', botId: 'bot_alpha', limits: { maxConcurrent: 999 } }, 'invalid_request'],
    [
      { action: 'uploadAvatar', botId: 'bot_alpha', mimeType: 'image/svg+xml', dataBase64: 'AA==' },
      'invalid_request',
    ],
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
    assert.equal(calls.length, before, `Rejected input called host: ${JSON.stringify(bad)}`)
  }

  // 2. List strictly projects safe fields: strips channel secrets, webhooks, tokens, raw errors, fake-agent.
  calls.length = 0
  const listRes = await service.handle(0, 2, { action: 'list' })
  const listJson = JSON.stringify(listRes)
  assert.ok(!listJson.includes(SECRET_TOKEN), 'List leaked secret token')
  assert.ok(!listJson.includes(CHANNEL_KEY), 'List leaked channel key')
  assert.ok(!listJson.includes(WEBHOOK_URL), 'List leaked webhook URL')
  assert.ok(!listJson.includes('123456'), 'List leaked pairing code')
  assert.ok(!listJson.includes('owner-secret-123'), 'List leaked ownerIds')
  assert.ok(!listJson.includes('-100999999'), 'List leaked external chatId')
  assert.ok(!listJson.includes('fake-agent'), 'List leaked fake-agent bot')
  assert.ok(!listJson.includes('req_orphan'), 'List leaked orphan request')

  assert.equal(listRes.action, 'list')
  assert.equal(listRes.bots.length, 1)
  assert.equal(listRes.bots[0].id, 'bot_alpha')
  assert.equal(listRes.bots[0].projectGrants.length, 1)
  assert.equal(listRes.bots[0].folderGrants.length, 1)
  assert.equal(listRes.bots[0].sshGrants.length, 1)
  assert.equal(listRes.bots[0].sshGrants[0].held, true)
  assert.equal(listRes.bots[0].otherGrantCount, 0)
  assert.equal(listRes.bots[0].chats.length, 3, 'Channel chat is projected without external chatId')
  const channelChat = listRes.bots[0].chats.find((c) => c.id === 'chat_chan_1')
  assert.equal(channelChat?.kind, 'channel')
  assert.equal(channelChat?.channelTitle, 'Secret Telegram Group')
  assert.equal(listRes.bots[0].channelChatCount, 1)
  assert.equal(listRes.bots[0].notify.done, false)
  assert.equal(listRes.bots[0].collab.acceptHandoffs, true)
  assert.equal(listRes.bots[0].showWorkInProjects, true)
  assert.equal(listRes.bots[0].syncMode, 'single_host')
  assert.equal(listRes.bots[0].limits.inactivityLimitMinutes, 15)
  assert.deepEqual(
    listRes.bots[0].channels,
    [],
    'Legacy host plugin channel status must not re-appear as connected channels',
  )
  assert.equal(listRes.requests.length, 1)
  assert.equal(listRes.requests[0].sourceKind, 'channel')
  assert.equal(listRes.requests[0].errorKind, 'auth')

  const forBot = { botId: 'bot_alpha', requestIds: ['req_1'] }
  const archive = await service.handle(0, 226, { action: 'archiveRequests', ...forBot })
  assert.equal(archive.requests[0].archived, true)
  const unarchive = await service.handle(0, 227, { action: 'unarchiveRequests', ...forBot })
  assert.equal(unarchive.requests[0].archived, false)
  const copy = await service.handle(0, 228, {
    action: 'copyAsMySession',
    botId: forBot.botId,
    sessionId: 'sess_bot_work_1',
  })
  assert.equal(copy.sessionId, 'copied-work')
  const deleted = await service.handle(0, 229, {
    action: 'deleteRequests',
    botId: forBot.botId,
    requestIds: ['req_older_1'],
  })
  assert.deepEqual(deleted.deletedRequestIds, ['req_older_1'])

  // 2b. Agent options projects models and efforts while filtering fake-agent.
  const optsRes = await service.handle(0, 201, { action: 'agentOptions' })
  assert.equal(optsRes.action, 'agentOptions')
  assert.equal(optsRes.options.length, 1)
  assert.equal(optsRes.options[0].agentId, 'codex')
  assert.equal(optsRes.options[0].models.length, 2)
  assert.equal(optsRes.options[0].effortsByModel['gpt-5.3-codex'].length, 3)

  // 3. Create supports full permissions, monogram avatar, model/effort, limits, syncMode, computer & folder grants.
  calls.length = 0
  const createRes = await service.handle(0, 3, {
    action: 'create',
    name: 'QA Helper',
    handle: 'qa-helper',
    description: 'Runs QA suites.',
    avatarKind: 'monogram',
    monogramText: 'QA',
    palette: 'sage',
    agentId: 'codex',
    model: 'gpt-5.3-codex',
    effort: 'high',
    chatLevel: 'full',
    roleMarkdown: 'Run unit tests and summarize.',
    projectGrants: [{ path: registeredProject, level: 'full' }],
    computerGrantLevel: 'commands',
    folderGrants: [{ path: extraFolder, level: 'write' }],
    limits: { maxConcurrent: 4, maxDaily: 50, timeLimitMinutes: 60, maxUnattendedRounds: 10 },
    showWorkInProjects: false,
    syncMode: 'replica',
  })
  assert.equal(createRes.action, 'create')
  assert.equal(createRes.bot.chatLevel, 'full')
  assert.equal(createRes.bot.model, 'gpt-5.3-codex')
  assert.equal(createRes.bot.effort, 'high')
  assert.deepEqual(createRes.bot.avatar, { kind: 'monogram', text: 'QA', palette: 'sage' })
  assert.equal(createRes.bot.projectGrants[0].level, 'full')
  assert.equal(createRes.bot.computerGrantLevel, 'commands')
  assert.equal(createRes.bot.folderGrants[0].level, 'write')
  assert.equal(createRes.bot.limits.maxConcurrent, 4)
  assert.equal(createRes.bot.showWorkInProjects, false)
  assert.equal(createRes.bot.syncMode, 'replica')
  const createCall = calls.find(([m]) => m === 'bots.create')
  assert.equal(createCall[1].channels, undefined)
  assert.equal(
    'showWorkInProjects' in createCall[1],
    false,
    'create with showWorkInProjects: false omits the field like upstream',
  )

  // Default create without chatLevel or showWorkInProjects follows agent default (null) and bot_private (false).
  calls.length = 0
  const safeCreateRes = await service.handle(0, 301, {
    action: 'create',
    name: 'Safe Bot',
    handle: 'safe-bot',
    agentId: 'codex',
  })
  assert.equal(safeCreateRes.bot.chatLevel, null)
  assert.equal(safeCreateRes.bot.showWorkInProjects, false)
  const safeCreateCall = calls.find(([m]) => m === 'bots.create')
  assert.equal(
    'showWorkInProjects' in safeCreateCall[1],
    false,
    'default create must not send showWorkInProjects',
  )

  // Explicit showWorkInProjects: true (e.g. from a create_bot proposal prefill) is forwarded.
  calls.length = 0
  const publicCreateRes = await service.handle(0, 302, {
    action: 'create',
    name: 'Public Bot',
    handle: 'public-bot',
    agentId: 'codex',
    showWorkInProjects: true,
  })
  assert.equal(publicCreateRes.bot.showWorkInProjects, true)
  const publicCreateCall = calls.find(([m]) => m === 'bots.create')
  assert.equal(publicCreateCall[1].showWorkInProjects, true)

  // 4. Editing only name preserves image avatar, full chatLevel, existing full/SSH/folder grants,
  // and does not touch ROLE.md.
  botStore.set(
    'bot_alpha',
    makeBotView({
      avatar: { kind: 'image', file: 'avatar.webp' },
      chatLevel: 'full',
      grants: [
        {
          kind: 'project',
          hostId: null,
          path: registeredProject,
          name: 'registered-bot-project',
          level: 'full',
        },
        {
          kind: 'ssh',
          serverId: SSH_SERVER,
          name: 'Prod Box',
          level: 'read',
        },
        {
          kind: 'folder',
          hostId: null,
          path: extraFolder,
          name: 'extra',
          level: 'read',
        },
      ],
    }),
  )
  calls.length = 0
  const renameRes = await service.handle(0, 4, {
    action: 'update',
    botId: 'bot_alpha',
    name: 'Release Shepherd Renamed',
  })
  assert.equal(renameRes.action, 'update')
  assert.equal(renameRes.bot.name, 'Release Shepherd Renamed')
  assert.equal(renameRes.bot.avatar.isImage, true)
  assert.equal(renameRes.bot.avatar.kind, 'image')
  assert.equal(renameRes.bot.chatLevel, 'full')
  assert.equal(renameRes.bot.projectGrants[0].level, 'full')
  assert.equal(renameRes.bot.sshGrants.length, 1)
  assert.equal(renameRes.bot.otherGrantCount, 0)
  const renameCall = calls.find(([m]) => m === 'bots.update')
  assert.deepEqual(renameCall[1].changes, { name: 'Release Shepherd Renamed' })

  // 4b. Update supports clearing chatLevel to null, setting full project grant, limits, notify, collab, syncMode.
  await assert.rejects(
    () =>
      service.handle(0, 40, {
        action: 'update',
        botId: 'bot_alpha',
        roleMarkdown: 'Missing hash must fail',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  calls.length = 0
  const updateRes = await service.handle(0, 41, {
    action: 'update',
    botId: 'bot_alpha',
    name: 'Release Shepherd v2',
    model: 'gpt-5.3-codex',
    effort: 'xhigh',
    chatLevel: null,
    roleMarkdown: 'Updated role text.',
    expectedRoleHash: ROLE_HASH,
    grantChanges: {
      set: [{ path: secondProject, level: 'full' }],
      computerLevel: 'write',
    },
    limits: { maxConcurrent: null, maxDaily: 100, timeLimitMinutes: 120 },
    notify: { waiting: true, done: true, failed: false },
    collab: { private: true, acceptHandoffs: false, exceptions: ['bot_created'] },
    showWorkInProjects: false,
    syncMode: 'replica',
  })
  assert.equal(updateRes.action, 'update')
  assert.equal(updateRes.bot.name, 'Release Shepherd v2')
  assert.equal(updateRes.bot.model, 'gpt-5.3-codex')
  assert.equal(updateRes.bot.effort, 'xhigh')
  assert.equal(updateRes.bot.chatLevel, null)
  assert.equal(updateRes.bot.projectGrants.length, 2)
  assert.equal(updateRes.bot.projectGrants.find((g) => g.path === secondProject)?.level, 'full')
  assert.equal(updateRes.bot.computerGrantLevel, 'write')
  assert.equal(updateRes.bot.sshGrants.length, 1, 'SSH grant must be preserved')
  assert.equal(updateRes.bot.otherGrantCount, 0)

  // 4b2. Full grant selectors: remote computer/project, SSH server, and MCP tool grants.
  const resourcesRes = await service.handle(0, 415, {
    action: 'listResources',
    botId: 'bot_alpha',
    force: true,
  })
  assert.equal(resourcesRes.action, 'listResources')
  assert.equal(resourcesRes.targets.length, 3)
  assert.equal(resourcesRes.sshServers.length, 2)
  assert.equal(resourcesRes.mcpServers.length, 2)
  const linearMcp = resourcesRes.mcpServers.find((s) => s.server === 'linear')
  assert.equal(linearMcp?.running, true)
  assert.equal(linearMcp?.tools.length, 2)
  assert.equal(linearMcp?.tools[0]?.description, 'Read an issue')
  assert.equal(linearMcp?.tools[0]?.readOnly, true)
  assert.equal(linearMcp?.tools[1]?.readOnly, false)

  const multiGrantRes = await service.handle(0, 416, {
    action: 'update',
    botId: 'bot_alpha',
    grantChanges: {
      set: [
        {
          hostId: 'host_remote_1',
          hostName: 'Linux DevBox',
          path: '/srv/remote-app',
          name: 'remote-app',
          level: 'commands',
        },
      ],
      setComputers: [{ hostId: 'host_remote_1', hostName: 'Linux DevBox', level: 'read' }],
      setSsh: [{ serverId: 'ssh-srv-staging', name: 'Staging Box', level: 'exec' }],
      setMcpTools: [{ server: 'linear', tool: 'get_issue' }],
    },
  })
  assert.equal(
    multiGrantRes.bot.projectGrants.some(
      (g) => g.hostId === 'host_remote_1' && g.path === '/srv/remote-app' && g.level === 'commands',
    ),
    true,
  )
  assert.equal(
    multiGrantRes.bot.computerGrants.some(
      (g) => g.hostId === 'host_remote_1' && g.level === 'read',
    ),
    true,
  )
  assert.equal(multiGrantRes.bot.sshGrants.length, 2)
  assert.deepEqual(multiGrantRes.bot.mcpToolGrants, [
    { server: 'linear', tool: 'get_issue', grantedAt: null },
  ])

  const rmGrantRes = await service.handle(0, 417, {
    action: 'update',
    botId: 'bot_alpha',
    grantChanges: {
      remove: [{ hostId: 'host_remote_1', path: '/srv/remote-app' }],
      removeComputers: ['host_remote_1'],
      removeSsh: ['ssh-srv-staging'],
      removeMcpTools: [{ server: 'linear', tool: 'get_issue' }],
    },
  })
  assert.equal(rmGrantRes.bot.sshGrants.length, 1)
  assert.equal(rmGrantRes.bot.mcpToolGrants.length, 0)
  assert.equal(
    rmGrantRes.bot.computerGrants.some((g) => g.hostId === 'host_remote_1'),
    false,
  )
  assert.equal(updateRes.bot.limits.maxConcurrent, null)
  assert.equal(updateRes.bot.limits.maxDaily, 100)
  assert.equal(updateRes.bot.notify.failed, false)
  assert.equal(updateRes.bot.collab.private, true)
  assert.deepEqual(updateRes.bot.collab.exceptions, ['bot_created'])
  assert.equal(updateRes.bot.syncMode, 'replica')

  // 4c. Avatar upload (with crop), 5-state SVG read, pack listing, and cross-host bundle apply never leak local paths/filenames.
  const upAvatar = await service.handle(0, 420, {
    action: 'uploadAvatar',
    botId: 'bot_alpha',
    mimeType: 'image/png',
    dataBase64: TINY_PNG_B64,
    crop: { x: 10, y: -5, scale: 1.5 },
  })
  assert.equal(upAvatar.bot.avatar.kind, 'image')
  assert.deepEqual(upAvatar.bot.avatar.crop, { x: 10, y: -5, scale: 1.5 })
  assert.equal(JSON.stringify(upAvatar.bot).includes('avatar.webp'), false)

  const readAvatar = await service.handle(0, 421, { action: 'readAvatar', botId: 'bot_alpha' })
  assert.equal(readAvatar.dataUrl, `data:image/png;base64,${TINY_PNG_B64}`)

  const packsRes = await service.handle(0, 422, { action: 'listAvatarPacks' })
  assert.equal(packsRes.packs.length, 1)
  assert.equal(
    packsRes.packs[0].avatars[0].previewDataUrl?.startsWith('data:image/svg+xml;base64,'),
    true,
  )
  assert.deepEqual(packsRes.packs[0].avatars[0].states, ['idle', 'working'])
  assert.equal(JSON.stringify(packsRes).includes('/secret/local/path'), false)

  const packApply = await service.handle(0, 423, {
    action: 'applyPackAvatar',
    botId: 'bot_alpha',
    packId: 'origami-plus',
    avatarId: 'cat',
    palette: 'amber',
  })
  assert.equal(packApply.bot.avatar.kind, 'pack')
  assert.equal(packApply.bot.avatar.packId, 'origami-plus')
  assert.equal(packApply.bot.avatar.mode, 'tinted')
  assert.deepEqual(packApply.bot.avatar.states, ['idle', 'working'])
  assert.equal(JSON.stringify(packApply.bot).includes('pack-cat.png'), false)
  assert.equal(JSON.stringify(packApply.bot).includes('pack-cat-working.svg'), false)

  const readWorkingSvg = await service.handle(0, 424, {
    action: 'readAvatar',
    botId: 'bot_alpha',
    state: 'working',
  })
  assert.equal(readWorkingSvg.state, 'working')
  assert.equal(readWorkingSvg.dataUrl?.startsWith('data:image/svg+xml;base64,'), true)
  assert.equal(JSON.stringify(readWorkingSvg).includes('pack-cat-working.svg'), false)

  const bundleApply = await service.handle(0, 425, {
    action: 'applyPackAvatar',
    botId: 'bot_alpha',
    packId: 'origami-plus',
    avatarId: 'cat',
    palette: 'indigo',
    bundle: {
      mode: 'tinted',
      defaultPalette: 'indigo',
      files: {
        idle: {
          mime: 'image/svg+xml',
          dataBase64: Buffer.from(
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="20" fill="currentColor"/></svg>',
            'utf8',
          ).toString('base64'),
        },
      },
    },
  })
  assert.equal(bundleApply.bot.avatar.kind, 'pack')
  assert.equal(bundleApply.bot.avatar.palette, 'indigo')

  // 4d. Check folder & reveal workspace & show.
  const folderOk = await service.handle(0, 430, { action: 'checkFolder', path: extraFolder })
  assert.equal(folderOk.ok, true)
  const folderBad = await service.handle(0, 431, { action: 'checkFolder', path: '/etc/shadow' })
  assert.equal(folderBad.ok, false)
  assert.equal(folderBad.code, 'system_directory')
  const revealRes = await service.handle(0, 432, { action: 'revealWorkspace', botId: 'bot_alpha' })
  assert.equal(revealRes.ok, true)
  const showRes = await service.handle(0, 433, {
    action: 'show',
    botId: 'bot_alpha',
    chatSessionId: 'sess_bot_main_1',
    opened: true,
  })
  assert.equal(showRes.action, 'show')

  // 4e. Upstream paging (listChats, listRequests), keptWork, and grantConfirm (with zero ID leaks).
  assert.deepEqual(listRes.requestsBefore, {
    bot_alpha: { at: 1_700_000_400_000, id: 'req_1' },
  })
  assert.equal(listRes.bots[0].chatPage.openTotal, 4)
  assert.equal(listRes.bots[0].grantHolds.length, 1)
  assert.equal(listRes.bots[0].grantHolds[0].label, 'Prod Box')
  const olderChats = await service.handle(0, 434, {
    action: 'listChats',
    botId: 'bot_alpha',
    archived: false,
    before: { at: 1_700_000_000_000, id: 'chat_main_1' },
    limit: 20,
  })
  assert.equal(olderChats.chats.length, 2, 'Both personal and channel chats are returned cleanly')
  assert.equal(olderChats.chats[0].id, 'chat_older_1')
  assert.equal(olderChats.chats[1].kind, 'channel')
  const olderReqs = await service.handle(0, 435, {
    action: 'listRequests',
    botId: 'bot_alpha',
    before: { at: 1_700_000_400_000, id: 'req_1' },
  })
  assert.equal(olderReqs.requests.length, 1)
  assert.equal(olderReqs.requests[0].id, 'req_older_1')
  const kept = await service.handle(0, 436, { action: 'keptWork', botId: 'bot_alpha' })
  assert.deepEqual(kept, {
    action: 'keptWork',
    botId: 'bot_alpha',
    sessions: 3,
    projects: ['registered-bot-project', 'second-bot-project'],
  })
  const holdId = listRes.bots[0].grantHolds[0].id
  const confirmed = await service.handle(0, 437, {
    action: 'grantConfirm',
    botId: 'bot_alpha',
    holdId,
  })
  assert.equal(confirmed.bot.grantHolds.length, 0)

  // 5. Pause blocks sendChat until user explicitly resumes.
  const pauseRes = await service.handle(0, 5, {
    action: 'setPaused',
    botId: 'bot_alpha',
    paused: true,
  })
  assert.equal(pauseRes.bot.paused, true)
  await assert.rejects(
    () => service.handle(0, 6, { action: 'sendChat', botId: 'bot_alpha', text: 'Hello' }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  const resumeRes = await service.handle(0, 7, {
    action: 'setPaused',
    botId: 'bot_alpha',
    paused: false,
  })
  assert.equal(resumeRes.bot.paused, false)

  // 6. Explicit user chat flow: sendMain, newChat, sendChat with start override, setChatLevel (incl. full),
  // rename, setDefault, archive, restore, deleteChat, and channel-chat blocking.
  calls.length = 0
  const sendMainRes = await service.handle(0, 8, {
    action: 'sendChat',
    botId: 'bot_alpha',
    text: 'Summarize open work',
    start: { agentId: 'codex', model: 'gpt-5.3-codex', effort: 'high' },
  })
  assert.equal(sendMainRes.action, 'sendChat')
  assert.equal(sendMainRes.sessionId, 'sess_bot_main_1')
  const sendMainCall = calls.find(([m]) => m === 'bots.sendMain')
  assert.deepEqual(sendMainCall[1].start, {
    agentId: 'codex',
    model: 'gpt-5.3-codex',
    effort: 'high',
  })

  const newChatRes = await service.handle(0, 9, { action: 'newChat', botId: 'bot_alpha' })
  assert.equal(newChatRes.chatId, 'chat_user_new')

  const chatLvlRes = await service.handle(0, 91, {
    action: 'setChatLevel',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
    level: 'full',
  })
  assert.equal(chatLvlRes.bot.chats.find((c) => c.id === 'chat_user_2')?.level, 'full')

  calls.length = 0
  const sendSecondaryRes = await service.handle(0, 10, {
    action: 'sendChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
    text: 'Check branch diff',
  })
  assert.equal(sendSecondaryRes.sessionId, 'sess_bot_user_2')
  assert.equal(
    calls.some(([m]) => m === 'bots.sendChat'),
    true,
  )

  // Channel chat supports Kettu-internal replies via bots.sendChat (never pushes outbound)
  // and readable history without artificial read-only lock.
  calls.length = 0
  const sendChannelRes = await service.handle(0, 11, {
    action: 'sendChat',
    botId: 'bot_alpha',
    chatId: 'chat_chan_1',
    text: 'Discuss this channel thread inside Kettu',
  })
  assert.equal(sendChannelRes.action, 'sendChat')
  assert.equal(
    calls.some(([m, p]) => m === 'bots.sendChat' && p.chatId === 'chat_chan_1'),
    true,
  )

  // Host-enforced restriction: setDefaultChat on channel chat fails with operation_restricted.
  await assert.rejects(
    () =>
      service.handle(0, 112, {
        action: 'setDefaultChat',
        botId: 'bot_alpha',
        chatId: 'chat_chan_1',
      }),
    {
      name: 'PreviewError',
      code: 'operation_restricted',
    },
  )

  // Blank-chat archive semantic: create -> newChat -> renameChat -> archiveChat (no messages)
  // deletes the empty chat and records it in chatPage.removed.
  const blankNew = await service.handle(0, 1121, { action: 'newChat', botId: 'bot_alpha' })
  await service.handle(0, 1122, {
    action: 'renameChat',
    botId: 'bot_alpha',
    chatId: blankNew.chatId,
    title: 'Blank Draft',
  })
  const blankArchived = await service.handle(0, 1123, {
    action: 'archiveChat',
    botId: 'bot_alpha',
    chatId: blankNew.chatId,
  })
  assert.equal(
    blankArchived.bot.chats.some((c) => c.id === blankNew.chatId),
    false,
    'Archiving an empty chat without messages must delete it',
  )
  assert.ok(blankArchived.bot.chatPage?.removed?.includes(blankNew.chatId))

  // Multi-page older chats (omitted from bots.get() newest window) support rename, level,
  // setDefault, archive, restore, sendChat, deleteChat, on-demand chatHistory, and push merge.
  const olderArchHist = await service.handle(0, 1124, {
    action: 'chatHistory',
    botId: 'bot_alpha',
    sessionId: 'sess_older_arch_1',
  })
  assert.equal(olderArchHist.readOnly, true)

  const olderRestored = await service.handle(0, 1125, {
    action: 'restoreChat',
    botId: 'bot_alpha',
    chatId: 'chat_older_arch_1',
  })
  assert.equal(olderRestored.bot.chats.find((c) => c.id === 'chat_older_arch_1')?.archived, false)

  const olderRenamed = await service.handle(0, 1126, {
    action: 'renameChat',
    botId: 'bot_alpha',
    chatId: 'chat_older_1',
    title: 'Older Open Renamed',
  })
  assert.equal(
    olderRenamed.bot.chats.find((c) => c.id === 'chat_older_1')?.title,
    'Older Open Renamed',
  )

  const olderLeveled = await service.handle(0, 1127, {
    action: 'setChatLevel',
    botId: 'bot_alpha',
    chatId: 'chat_older_1',
    level: 'write',
  })
  assert.equal(olderLeveled.bot.chats.find((c) => c.id === 'chat_older_1')?.level, 'write')

  const olderSent = await service.handle(0, 1128, {
    action: 'sendChat',
    botId: 'bot_alpha',
    chatId: 'chat_older_1',
    text: 'Follow up on older paged chat',
  })
  assert.equal(olderSent.sessionId, 'sess_older_1')

  // Locate a single chat on demand via listChats({ chatId }).
  const locateRes = await service.handle(0, 1129, {
    action: 'listChats',
    botId: 'bot_alpha',
    chatId: 'chat_older_1',
  })
  assert.equal(locateRes.chats.length, 1)
  assert.equal(locateRes.chats[0].id, 'chat_older_1')

  // Async bot.changed with chatPage.removed drops a removed older chat cleanly.
  emitted.length = 0
  const baseForPush = makeBotView({
    chatPage: {
      open: { total: 3, before: { at: 1_700_000_000_000, id: 'chat_main_1' } },
      archived: { total: 0, before: null },
      removed: ['chat_older_arch_1'],
    },
  })
  service.receive({ type: 'bot.changed', bot: baseForPush })
  const pushedBot = emitted.find((e) => e.data?.event === 'botChanged')?.data?.bot
  assert.ok(pushedBot)
  assert.equal(
    pushedBot.chats.some((c) => c.id === 'chat_older_arch_1'),
    false,
    'Removed chat in chatPage.removed must be dropped on bot.changed merge',
  )
  assert.ok(pushedBot.chatPage.removed.includes('chat_older_arch_1'))

  const renamedChat = await service.handle(0, 110, {
    action: 'renameChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
    title: 'Branch diff review',
  })
  assert.equal(
    renamedChat.bot.chats.find((c) => c.id === 'chat_user_2')?.title,
    'Branch diff review',
  )

  const setDefRes = await service.handle(0, 111, {
    action: 'setDefaultChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
  })
  assert.equal(setDefRes.bot.defaultChatId, 'chat_user_2')

  const archRes = await service.handle(0, 114, {
    action: 'archiveChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
  })
  assert.equal(archRes.bot.chats.find((c) => c.id === 'chat_user_2')?.archived, true)

  const archHist = await service.handle(0, 117, {
    action: 'chatHistory',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_user_2',
  })
  assert.equal(archHist.readOnly, true)

  const restoreRes = await service.handle(0, 118, {
    action: 'restoreChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
  })
  assert.equal(restoreRes.bot.chats.find((c) => c.id === 'chat_user_2')?.archived, false)

  const delChatRes = await service.handle(0, 119, {
    action: 'deleteChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_new',
  })
  assert.equal(
    delChatRes.bot.chats.some((c) => c.id === 'chat_user_new'),
    false,
  )

  // 7. Transcript inspection enforces ownership and strips secrets/raw tool inputs/errors.
  const mainHist = await service.handle(0, 12, {
    action: 'chatHistory',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_main_1',
  })
  const mainHistJson = JSON.stringify(mainHist)
  assert.ok(!mainHistJson.includes(SECRET_TOKEN), 'Transcript leaked secret')
  assert.ok(!mainHistJson.includes('/home/user/.ssh'), 'Transcript leaked raw error path')
  assert.equal(mainHist.readOnly, false)
  assert.equal(mainHist.entries.length, 4)

  const workHist = await service.handle(0, 13, {
    action: 'chatHistory',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_work_1',
  })
  assert.equal(workHist.readOnly, true)

  const chanHist = await service.handle(0, 14, {
    action: 'chatHistory',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_user_2',
  })
  assert.equal(chanHist.readOnly, false)

  // 7b. New upstream RPCs: resetMain, prepareChat, discardPrepared, listCommands, dispatch, dismissIdle, space.*, moveHome.
  const prepRes = await service.handle(0, 141, {
    action: 'prepareChat',
    botId: 'bot_alpha',
    start: { agentId: 'codex', model: 'gpt-5.3-codex' },
    replace: true,
  })
  assert.equal(prepRes.preparedId, 'prep_1')
  assert.equal(prepRes.commands.length, 2)

  const discardRes = await service.handle(0, 142, {
    action: 'discardPrepared',
    botId: 'bot_alpha',
    preparedId: 'prep_1',
  })
  assert.equal(discardRes.action, 'discardPrepared')

  const cmdsRes = await service.handle(0, 143, {
    action: 'listCommands',
    botId: 'bot_alpha',
    agentId: 'codex',
  })
  assert.equal(cmdsRes.commands.length, 1)

  const resetRes = await service.handle(0, 144, {
    action: 'resetMain',
    botId: 'bot_alpha',
  })
  assert.equal(resetRes.bot.mainSessionId, null)

  const dispatchRes = await service.handle(0, 145, {
    action: 'dispatch',
    botId: 'bot_alpha',
    targetHostId: 'host_remote_1',
    projectPath: '/srv/remote-app',
    title: 'Run smoke tests',
    prompt: 'Execute smoke checks on remote-app.',
    worktree: true,
  })
  assert.equal(dispatchRes.request.id, 'req_dispatched_1')
  assert.equal(dispatchRes.request.remoteHost, true)

  const dismissRes = await service.handle(0, 146, {
    action: 'dismissIdle',
    botIds: ['bot_alpha'],
  })
  assert.equal(dismissRes.dismissed, 1)

  // Verify 30-day idle eligibility (legacy host plugin channel metadata must not affect it).
  const oldCreated = Date.now() - 40 * 86_400_000
  botStore.set(
    'bot_idle_test',
    makeBotView({
      id: 'bot_idle_test',
      name: 'Dormant Bot',
      handle: 'dormant-bot',
      activeCount: 0,
      pendingHostCount: 0,
      channels: {},
      webhooks: [],
      createdAt: oldCreated,
      lastWorkAt: null,
      lastActivityAt: oldCreated,
    }),
  )
  const idleList = await service.handle(0, 1461, { action: 'list' })
  assert.equal(
    idleList.bots.find((b) => b.id === 'bot_idle_test')?.idleEligible,
    true,
    '30+ day idle bot with no entries must be idleEligible',
  )
  botStore.delete('bot_idle_test')

  // Space delegation: space.* routes cleanly to BotSpaceService + receives memoryProposals.
  const spaceListRes = await service.handle(0, 147, {
    action: 'space.list',
    botId: 'bot_alpha',
  })
  assert.equal(spaceListRes.action, 'space.list')
  assert.equal(spaceListRes.notes.length, 1)
  emitted.length = 0
  service.receive({
    type: 'bot.memoryProposals',
    botId: 'bot_alpha',
    proposals: [
      { sessionId: 'sess_1', entryId: 'e_1', title: 'Remember build flag', description: '' },
    ],
  })
  assert.equal(emitted[0]?.data?.event, 'space.memoryProposals')

  // Move home rejects offline host and moves to online remote host cleanly.
  await assert.rejects(
    () =>
      service.handle(0, 148, {
        action: 'moveHome',
        botId: 'bot_created',
        hostId: 'host_offline_1',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const moveRes = await service.handle(0, 149, {
    action: 'moveHome',
    botId: 'bot_created',
    hostId: 'host_remote_1',
  })
  assert.deepEqual(moveRes, {
    action: 'moveHome',
    botId: 'bot_created',
    hostId: 'host_remote_1',
  })
  // Re-insert bot_created for subsequent delete test.
  botStore.set(
    'bot_created',
    makeBotView({ id: 'bot_created', name: 'QA Helper', handle: 'qa-helper' }),
  )

  // 8. Cancel request verifies bot ownership.
  await assert.rejects(
    () =>
      service.handle(0, 16, {
        action: 'cancelRequest',
        botId: 'bot_created',
        requestId: 'req_1',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  const cancelRes = await service.handle(0, 17, {
    action: 'cancelRequest',
    botId: 'bot_alpha',
    requestId: 'req_1',
  })
  assert.equal(cancelRes.request.status, 'cancelled')

  // 8a. Older uncached work request cancel succeeds directly without client existence fence,
  //     plus retryPending, moveToFront, archiveRequests, unarchiveRequests, archiveDone,
  //     deleteRequests, copyAsMySession, exportBot, grantAsks/handoffs/relocation/createdBy,
  //     and answerGrantAsk (target + ssh) all follow host protocol cleanly.
  const olderCancel = await service.handle(0, 170, {
    action: 'cancelRequest',
    botId: 'bot_alpha',
    requestId: 'req_older_uncached_99',
  })
  assert.equal(olderCancel.request.id, 'req_older_uncached_99')
  assert.equal(olderCancel.request.status, 'cancelled')

  const retryRes = await service.handle(0, 171, {
    action: 'retryPending',
    botId: 'bot_alpha',
    requestId: 'req_1',
  })
  assert.equal(retryRes.request.status, 'queued')

  const frontRes = await service.handle(0, 172, {
    action: 'moveToFront',
    botId: 'bot_alpha',
    requestId: 'req_1',
  })
  assert.equal(frontRes.action, 'moveToFront')

  const archReqsRes = await service.handle(0, 173, {
    action: 'archiveRequests',
    botId: 'bot_alpha',
    requestIds: ['req_1'],
  })
  assert.equal(archReqsRes.requests[0].archived, true)

  const unarchReqsRes = await service.handle(0, 174, {
    action: 'unarchiveRequests',
    botId: 'bot_alpha',
    requestIds: ['req_1'],
  })
  assert.equal(unarchReqsRes.requests[0].archived, false)

  const archDoneRes = await service.handle(0, 1741, {
    action: 'archiveDone',
    botId: 'bot_alpha',
  })
  assert.equal(archDoneRes.archived, 1)

  const delReqsRes = await service.handle(0, 1742, {
    action: 'deleteRequests',
    botId: 'bot_alpha',
    requestIds: ['req_older_1'],
  })
  assert.deepEqual(delReqsRes.deletedRequestIds, ['req_older_1'])

  const copyWorkRes = await service.handle(0, 1743, {
    action: 'copyAsMySession',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_work_1',
  })
  assert.deepEqual(copyWorkRes, {
    action: 'copyAsMySession',
    botId: 'bot_alpha',
    sessionId: 'copied-work',
  })

  const exportRes = await service.handle(0, 1744, {
    action: 'exportBot',
    botId: 'bot_alpha',
  })
  assert.equal(exportRes.fileName, 'release-shepherd.zip')
  assert.equal(Buffer.from(exportRes.base64, 'base64')[0], 80)

  // Grant asks, handoffs, relocatedTo, createdBy, SSH hold targetId, and answerGrantAsk.
  botStore.set(
    'bot_alpha',
    makeBotView({
      grantHolds: [{ kind: 'ssh', serverId: SSH_SERVER, was: 'read' }],
      grantAsks: [
        {
          sessionId: 'sess_bot_main_1',
          entryId: 'entry_target_ask_1',
          projectName: 'second-bot-project',
          hostId: null,
          hostName: 'This Mac',
          level: 'write',
          expiresAt: Date.now() + 60_000,
        },
        {
          sessionId: 'sess_bot_main_1',
          entryId: 'entry_ssh_ask_1',
          projectName: null,
          hostName: 'deploy@10.0.0.5:22',
          level: 'read',
          expiresAt: Date.now() + 60_000,
          ssh: { alias: 'Prod Box', level: 'exec' },
        },
      ],
      handoffs: [
        {
          id: 'ho_1',
          fromBotId: 'bot_alpha',
          toBotId: 'bot_created',
          title: 'Review release notes',
          status: 'running',
          createdAt: 1700000100000,
          endedAt: null,
        },
      ],
      relocatedTo: { hostId: 'host_remote_1', hostName: 'Linux DevBox', movedAt: 1700000200000 },
      createdBy: { kind: 'agent', botId: null, request: 'Create a release helper' },
    }),
  )
  const enrichedGet = await service.handle(0, 1745, { action: 'get', botId: 'bot_alpha' })
  assert.equal(enrichedGet.bot.grantHolds[0].targetId, SSH_SERVER)
  assert.equal(enrichedGet.bot.grantAsks.length, 2)
  assert.equal(enrichedGet.bot.grantAsks[0].kind, 'target')
  assert.equal(enrichedGet.bot.grantAsks[1].kind, 'ssh')
  assert.equal(enrichedGet.bot.handoffs.length, 1)
  assert.equal(enrichedGet.bot.relocatedTo.hostId, 'host_remote_1')
  assert.equal(enrichedGet.bot.createdBy.kind, 'agent')

  calls.length = 0
  const ansTargetRes = await service.handle(0, 1746, {
    action: 'answerGrantAsk',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_main_1',
    entryId: 'entry_target_ask_1',
    kind: 'target',
    decision: 'allow_permanent',
    level: 'write',
  })
  assert.equal(ansTargetRes.bot.grantAsks.length, 1)
  assert.deepEqual(calls.find(([m]) => m === 'sessions.answerBotTargetAccess')[1], {
    sessionId: 'sess_bot_main_1',
    entryId: 'entry_target_ask_1',
    decision: 'allow_permanent',
    level: 'write',
    projectMode: 'selected_projects',
    projectPaths: [registeredProject],
  })

  const ansSshRes = await service.handle(0, 1747, {
    action: 'answerGrantAsk',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_main_1',
    entryId: 'entry_ssh_ask_1',
    kind: 'ssh',
    decision: 'allow_once',
  })
  assert.equal(ansSshRes.bot.grantAsks.length, 0)
  assert.ok(calls.some(([m]) => m === 'sessions.answerBotSshAccess'))

  for (const remove of [false, true]) {
    const entryId = remove ? 'unregister' : 'choose_scope'
    scopeAsk = {
      kind: 'bot_target_access',
      id: entryId,
      level: 'full',
      requestedProjectPath: null,
      unregisterProjectOnly: remove,
      availableProjects: [
        { path: registeredProject, name: 'Registered' },
        { path: secondProject, name: 'Second' },
      ],
    }
    botStore.set(
      'bot_alpha',
      makeBotView({
        grantAsks: [
          {
            sessionId: 'sess_bot_main_1',
            entryId,
            level: 'full',
            projectName: null,
            hostName: 'Desktop',
            unregisterProjectOnly: remove,
            expiresAt: Date.now() + 60_000,
          },
        ],
      }),
    )
    calls.length = 0
    const request = {
      action: 'answerGrantAsk',
      botId: 'bot_alpha',
      sessionId: 'sess_bot_main_1',
      entryId,
      kind: 'target',
      decision: 'allow_permanent',
      projectMode: 'selected_projects',
      ...(remove ? { unregisterProject: true } : { level: 'read' }),
    }
    await assert.rejects(service.handle(0, 1748, { ...request, projectIndices: [2] }), {
      code: 'invalid_request',
    })
    assert.ok(!calls.some(([method]) => method === 'sessions.answerBotTargetAccess'))
    await service.handle(0, 1749, { ...request, projectIndices: [1, 1] })
    assert.deepEqual(calls.find(([method]) => method === 'sessions.answerBotTargetAccess')[1], {
      sessionId: 'sess_bot_main_1',
      entryId,
      decision: 'allow_permanent',
      projectMode: 'selected_projects',
      projectPaths: [secondProject],
      ...(remove ? { unregisterProject: true } : { level: 'read' }),
    })
    scopeAsk = undefined
  }

  // 8b. Delete Bot removes it and forwards keepSessions.
  calls.length = 0
  const delBotRes = await service.handle(0, 175, {
    action: 'delete',
    botId: 'bot_created',
    keepSessions: false,
  })
  assert.deepEqual(delBotRes, { action: 'delete', botId: 'bot_created' })
  const delCall = calls.find(([m]) => m === 'bots.delete')
  assert.deepEqual(delCall[1], { botId: 'bot_created', keepSessions: false })

  // 9. Host errors never leak raw messages; conflict errors classify cleanly.
  failList = true
  await assert.rejects(
    () => service.handle(0, 18, { action: 'list' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET_TOKEN))
      return true
    },
  )
  failList = false

  handleTakenError = true
  await assert.rejects(
    () =>
      service.handle(0, 19, {
        action: 'create',
        name: 'Dup',
        handle: 'release-shepherd',
        agentId: 'codex',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  handleTakenError = false

  roleConflictError = true
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'update',
        botId: 'bot_alpha',
        roleMarkdown: 'Stale edit',
        expectedRoleHash: ROLE_HASH,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  roleConflictError = false

  // 10. Push events emit sanitized updates, ignore removed bot.channelsChanged without leaks or events, and stop after close().
  emitted.length = 0
  service.receive({ type: 'bot.changed', bot: makeBotView({ name: 'Pushed Name' }) })
  const countBeforeRemovedChannelEvent = emitted.length
  service.receive({
    type: 'bot.channelsChanged',
    channels: [
      {
        channelKey: CHANNEL_KEY,
        pluginId: 'telegram',
        pluginName: 'telegram',
        pluginTitle: 'Telegram',
        pluginIcon: null,
        channelId: 'tg-main',
        title: { en: 'Telegram' },
        shortLabel: 'TG',
        mode: 'connections',
        capabilities: {},
        howToAsk: '@bot',
        missingRequiredSettings: [],
        config: {
          enabled: true,
          defaultBotId: 'bot_alpha',
          ownerIds: ['owner-secret-123'],
          allowGroupMention: false,
          allowedChatIds: ['-100999999'],
        },
        state: 'reconnecting',
        detail: SECRET_TOKEN,
        connectedAt: 100,
        pairingCode: { code: '123456', expiresAt: 999999 },
        connections: [
          {
            id: 'conn_1',
            botId: 'bot_alpha',
            identity: { id: '999', label: '@secret_bot' },
            fields: { appId: SECRET_TOKEN },
            set: ['token'],
            active: true,
            state: 'reconnecting',
            detail: SECRET_TOKEN,
            conflict: true,
            connectedAt: 100,
            owners: [],
            pairingCode: { code: '654321', expiresAt: 999999 },
          },
        ],
      },
    ],
  })
  assert.equal(
    emitted.length,
    countBeforeRemovedChannelEvent,
    'Legacy bot.channelsChanged push must emit no event',
  )
  // Verify legacy plugin channel push did not cache metadata or revive channels on subsequent updates.
  const afterChannelPush = await service.handle(0, 20001, { action: 'get', botId: 'bot_alpha' })
  assert.deepEqual(afterChannelPush.bot.channels, [])
  assert.ok(!JSON.stringify(afterChannelPush).includes(CHANNEL_KEY))
  assert.ok(!JSON.stringify(afterChannelPush).includes('654321'))
  assert.ok(!JSON.stringify(afterChannelPush).includes('@secret_bot'))
  service.receive({ type: 'bot.request', request: makeRequest({ status: 'running' }) })
  service.receive({
    type: 'session.summary',
    summary: {
      id: 'sess_bot_main_1',
      status: 'running',
      bot: { botId: 'bot_alpha', role: 'main' },
    },
  })
  service.receive({ type: 'bot.requestsRemoved', botId: 'bot_alpha', requestIds: ['req_1'] })
  service.receive({ type: 'bot.removed', botId: 'bot_alpha' })
  assert.deepEqual(
    emitted.map((e) => e.data.event),
    ['botChanged', 'requestChanged', 'chatUpdated', 'requestsRemoved', 'botRemoved'],
  )
  assert.deepEqual(emitted[0].data.bot.channels, [])

  // 10b. Proposal creation forwards validated createdBy provenance and settles via bots.answerChange.
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 1001, {
        action: 'create',
        name: 'Bad Provenance',
        handle: 'bad-prov',
        agentId: 'codex',
        createdBy: { kind: 'bot', extra: 'nope' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 1002, {
        action: 'create',
        name: 'Bad Provenance 2',
        handle: 'bad-prov-2',
        agentId: 'codex',
        createdBy: { kind: 'alien', at: 10 },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const createdFromProposal = await service.handle(0, 1003, {
    action: 'create',
    name: 'Proposal Helper',
    handle: 'proposal-helper',
    agentId: 'codex',
    createdBy: {
      kind: 'bot',
      at: 1_700_000_000_000,
      botId: 'bot_alpha',
      botName: 'Release Shepherd',
      sessionId: 'sess_prop_1',
      request: 'Help triage releases',
    },
  })
  assert.equal(createdFromProposal.action, 'create')
  const createWithProvCall = calls.find(([m]) => m === 'bots.create')
  assert.equal(createWithProvCall?.[1]?.createdBy?.kind, 'bot')
  assert.equal(createWithProvCall?.[1]?.createdBy?.botId, 'bot_alpha')
  assert.equal(createWithProvCall?.[1]?.createdBy?.request, 'Help triage releases')

  calls.length = 0
  const settledRes = await service.handle(0, 1004, {
    action: 'settleCreateProposal',
    sessionId: 'sess_prop_1',
    entryId: 'entry-prop-9',
    createdBotId: createdFromProposal.bot.id,
  })
  assert.deepEqual(settledRes, {
    action: 'settleCreateProposal',
    ok: true,
    botId: createdFromProposal.bot.id,
    sessionId: 'sess_prop_1',
    entryId: 'entry-prop-9',
  })
  assert.deepEqual(
    calls.find(([m]) => m === 'bots.answerChange'),
    [
      'bots.answerChange',
      {
        sessionId: 'sess_prop_1',
        entryId: 'entry-prop-9',
        decision: 'confirm',
        createdBotId: createdFromProposal.bot.id,
      },
    ],
  )

  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 1005, {
        action: 'settleCreateProposal',
        sessionId: 'sess_prop_1',
        entryId: 'entry-prop-9',
        createdBotId: 'bot_nonexistent',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  assert.equal(
    calls.some(([m]) => m === 'bots.answerChange'),
    false,
  )

  await assert.rejects(
    () =>
      service.handle(0, 1006, {
        action: 'settleCreateProposal',
        sessionId: 'sess_prop_1',
        entryId: 'bad entry\nid',
        createdBotId: createdFromProposal.bot.id,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  proposalAlreadyAnswered = true
  await assert.rejects(
    () =>
      service.handle(0, 1007, {
        action: 'settleCreateProposal',
        sessionId: 'sess_prop_1',
        entryId: 'entry-prop-9',
        createdBotId: createdFromProposal.bot.id,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  proposalAlreadyAnswered = false

  // Agent options include permission modes.
  const modeOptsRes = await service.handle(0, 1008, { action: 'agentOptions' })
  assert.ok(
    modeOptsRes.options.some((o) => Array.isArray(o.modes) && o.modes.length > 0),
    'agentOptions must project permission modes',
  )

  // sendChat with attachments (picture + file) and allowed start.mode stages via attachments.add.
  calls.length = 0
  const pngB64 = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).toString('base64')
  const attSendRes = await service.handle(0, 1009, {
    action: 'sendChat',
    botId: 'bot_alpha',
    text: '',
    attachments: [
      { kind: 'picture', name: 'shot.png', mimeType: 'image/png', dataBase64: pngB64 },
      { kind: 'file', path: '/repo/README.md' },
    ],
    start: { agentId: 'codex', mode: 'workspace-write' },
  })
  assert.equal(attSendRes.action, 'sendChat')
  assert.equal(calls.filter(([m]) => m === 'attachments.add').length, 2)
  const sendWithAttCall = calls.find(([m]) => m === 'bots.sendMain' || m === 'bots.sendChat')
  assert.equal(sendWithAttCall?.[1]?.start?.mode, 'workspace-write')
  assert.equal(sendWithAttCall?.[1]?.content?.length, 2)
  assert.equal(sendWithAttCall?.[1]?.content?.[0]?.ref?.attachment?.name, 'shot.png')

  // Personal chat allows owner-selected mode regardless of bot.chatLevel (matches upstream botChatCeiling).
  await service.handle(0, 10101, {
    action: 'update',
    botId: 'bot_alpha',
    chatLevel: 'read',
  })
  const fullModeRes = await service.handle(0, 10102, {
    action: 'sendChat',
    botId: 'bot_alpha',
    text: 'Owner override',
    start: { agentId: 'codex', mode: 'agent-full-access' },
  })
  assert.equal(fullModeRes.action, 'sendChat')

  // Outside channel chat on grantHold rejects modes exceeding 'read' ceiling,
  // and historical channel grantHold projects generic 'Channel' label without leaking channelKey.
  const heldBot = botStore.get('bot_alpha')
  botStore.set('bot_alpha', {
    ...heldBot,
    grantHolds: [{ kind: 'channel', channelKey: 'tg:grp-held' }],
    chats: [
      ...heldBot.chats,
      {
        id: 'chat_held_group',
        kind: 'channel',
        sessionId: null,
        title: 'Held Group',
        archived: false,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_000_000,
        channel: {
          channelKey: 'tg:grp-held',
          channelType: 'telegram',
          chatId: 'grp-held',
          direct: false,
          title: 'Held Group',
        },
      },
    ],
  })
  const heldList = await service.handle(0, 10103, { action: 'list' })
  const heldProjected = heldList.bots.find((b) => b.id === 'bot_alpha')
  assert.deepEqual(heldProjected?.channels, [])
  assert.equal(heldProjected?.grantHolds[0]?.kind, 'channel')
  assert.equal(heldProjected?.grantHolds[0]?.label, 'Channel')
  assert.ok(!JSON.stringify(heldList).includes('tg:grp-held'))
  assert.equal(heldProjected?.chats.find((c) => c.id === 'chat_held_group')?.ceiling, 'read')
  assert.equal(
    heldProjected?.chats.find((c) => c.id === 'chat_held_group')?.channelTitle,
    undefined,
  )
  await assert.rejects(
    () =>
      service.handle(0, 1010, {
        action: 'sendChat',
        botId: 'bot_alpha',
        chatId: 'chat_held_group',
        text: 'Try bypass on held channel',
        start: { agentId: 'codex', mode: 'agent-full-access' },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // cancelChat, respondPermission, deliveryAction, and answerBotChange call real host RPCs.
  calls.length = 0
  const activeSessionId = fullModeRes.sessionId
  const cancelChatRes = await service.handle(0, 1011, {
    action: 'cancelChat',
    botId: 'bot_alpha',
    sessionId: activeSessionId,
  })
  assert.equal(cancelChatRes.action, 'cancelChat')
  assert.deepEqual(
    calls.find(([m]) => m === 'sessions.cancel'),
    ['sessions.cancel', { sessionId: activeSessionId }],
  )

  const permRes = await service.handle(0, 1012, {
    action: 'respondPermission',
    botId: 'bot_alpha',
    sessionId: activeSessionId,
    requestId: 'perm_req_1',
    optionId: 'allow_once',
  })
  assert.equal(permRes.action, 'respondPermission')
  assert.deepEqual(
    calls.find(([m]) => m === 'permissions.respond'),
    [
      'permissions.respond',
      { sessionId: activeSessionId, requestId: 'perm_req_1', optionId: 'allow_once' },
    ],
  )

  const delivRes = await service.handle(0, 1013, {
    action: 'deliveryAction',
    botId: 'bot_alpha',
    requestId: 'req_1',
    deliveryAction: 'merge',
  })
  assert.equal(delivRes.action, 'deliveryAction')
  assert.deepEqual(
    calls.find(([m]) => m === 'bots.deliveryAction'),
    ['bots.deliveryAction', { requestId: 'req_1', action: 'merge' }],
  )

  const changeAns = await service.handle(0, 1014, {
    action: 'answerBotChange',
    botId: 'bot_alpha',
    sessionId: activeSessionId,
    entryId: 'entry-change-1',
    decision: 'decline',
  })
  assert.equal(changeAns.action, 'answerBotChange')
  assert.deepEqual(
    calls.find(([m]) => m === 'bots.answerChange'),
    [
      'bots.answerChange',
      { sessionId: activeSessionId, entryId: 'entry-change-1', decision: 'decline' },
    ],
  )

  // Bot groups: list includes groups + supported flag, full CRUD/reorder/setGroup, push events,
  // validation, and graceful fallback when an older remote host returns unknown_method.
  const listWithGroups = await service.handle(0, 1020, { action: 'list' })
  assert.equal(listWithGroups.botGroupsSupported, true)
  assert.deepEqual(listWithGroups.botGroups, {
    groups: [{ id: 'grp_ops', name: 'Ops', order: 0 }],
    members: { bot_alpha: 'grp_ops' },
  })

  const groupsRes = await service.handle(0, 1021, { action: 'groups' })
  assert.equal(groupsRes.action, 'groups')
  assert.equal(groupsRes.supported, true)
  assert.deepEqual(groupsRes.state, listWithGroups.botGroups)

  const createdGroup = await service.handle(0, 1022, {
    action: 'createGroup',
    name: '  Release Team  ',
    botIds: ['bot_alpha'],
  })
  assert.equal(createdGroup.action, 'createGroup')
  assert.equal(createdGroup.group.name, 'Release Team')
  assert.equal(createdGroup.state.groups.length, 2)
  assert.equal(createdGroup.state.members.bot_alpha, createdGroup.group.id)

  const renamedGroup = await service.handle(0, 1023, {
    action: 'renameGroup',
    id: createdGroup.group.id,
    name: 'Release Squad',
  })
  assert.equal(renamedGroup.action, 'renameGroup')
  assert.equal(renamedGroup.group.name, 'Release Squad')
  assert.equal(
    renamedGroup.state.groups.find((g) => g.id === createdGroup.group.id)?.name,
    'Release Squad',
  )

  const reorderedGroups = await service.handle(0, 1024, {
    action: 'reorderGroups',
    ids: [createdGroup.group.id, 'grp_ops'],
  })
  assert.equal(reorderedGroups.action, 'reorderGroups')
  assert.deepEqual(
    reorderedGroups.groups.map((g) => g.id),
    [createdGroup.group.id, 'grp_ops'],
  )
  assert.deepEqual(
    reorderedGroups.state.groups.map((g) => g.order),
    [0, 1],
  )

  const assignedGroup = await service.handle(0, 1025, {
    action: 'setGroup',
    botId: 'bot_alpha',
    groupId: 'grp_ops',
  })
  assert.equal(assignedGroup.action, 'setGroup')
  assert.equal(assignedGroup.botId, 'bot_alpha')
  assert.equal(assignedGroup.groupId, 'grp_ops')
  assert.equal(assignedGroup.state.members.bot_alpha, 'grp_ops')

  const unassignedGroup = await service.handle(0, 1026, {
    action: 'setGroup',
    botId: 'bot_alpha',
    groupId: null,
  })
  assert.equal(unassignedGroup.groupId, null)
  assert.equal(unassignedGroup.state.members.bot_alpha, undefined)

  const deletedGroup = await service.handle(0, 1027, {
    action: 'deleteGroup',
    id: createdGroup.group.id,
  })
  assert.equal(deletedGroup.action, 'deleteGroup')
  assert.equal(deletedGroup.id, createdGroup.group.id)
  assert.deepEqual(
    deletedGroup.state.groups.map((g) => g.id),
    ['grp_ops'],
  )

  // Validation rejects blank names, bad IDs, duplicates, and unexpected fields.
  await assert.rejects(() => service.handle(0, 1028, { action: 'createGroup', name: '   ' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () => service.handle(0, 1029, { action: 'renameGroup', id: 'bad id', name: 'Valid' }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () => service.handle(0, 1030, { action: 'reorderGroups', ids: ['grp_ops', 'grp_ops'] }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(() => service.handle(0, 1031, { action: 'groups', extra: true }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })

  // Push event bot.groupsChanged sanitizes malformed groups and orphan member references.
  emitted.length = 0
  service.receive({
    type: 'bot.groupsChanged',
    state: {
      groups: [
        { id: 'grp_b', name: 'Beta', order: 5 },
        { id: 'bad id', name: 'Invalid', order: 0 },
        { id: 'grp_a', name: '  Alpha  ', order: 1 },
      ],
      members: {
        bot_alpha: 'grp_a',
        bot_orphan: 'grp_missing',
        '': 'grp_a',
      },
    },
  })
  assert.deepEqual(emitted, [
    {
      id: 0,
      data: {
        event: 'botGroupsChanged',
        state: {
          groups: [
            { id: 'grp_a', name: 'Alpha', order: 0 },
            { id: 'grp_b', name: 'Beta', order: 1 },
          ],
          members: { bot_alpha: 'grp_a' },
        },
      },
    },
  ])

  // Older remote host returning unknown_method: list succeeds with botGroupsSupported=false.
  groupsUnknownMethod = true
  try {
    const legacyList = await service.handle(0, 1032, { action: 'list' })
    assert.equal(legacyList.action, 'list')
    assert.ok(legacyList.bots.length > 0)
    assert.equal(legacyList.botGroupsSupported, false)
    assert.deepEqual(legacyList.botGroups, { groups: [], members: {} })

    const legacyGroups = await service.handle(0, 1033, { action: 'groups' })
    assert.deepEqual(legacyGroups, {
      action: 'groups',
      state: { groups: [], members: {} },
      supported: false,
    })

    await assert.rejects(() => service.handle(0, 1034, { action: 'createGroup', name: 'Ops' }), {
      name: 'PreviewError',
      code: 'unsupported_op',
    })
  } finally {
    groupsUnknownMethod = false
  }

  await service.close()
  emitted.length = 0
  service.receive({ type: 'bot.changed', bot: makeBotView() })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 21, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const module = await load('live-bots.ts')
    await verifyLiveBots(module.BotsService)

    // Verify rich transcript projection (error detail, tool diffs & live permission, bot cards).
    const [scope] = module.projectTranscriptEntries([
      {
        id: 'scope',
        kind: 'bot_target_access',
        botId: 'bot_alpha',
        botName: 'Alpha',
        hostName: 'Desktop',
        platform: 'win32',
        level: 'full',
        reason: 'Choose projects',
        requestedProjectPath: null,
        availableProjects: [{ name: 'App', path: 'C:/work/App' }],
        existingProjects: ['c:/work/app'],
        outcome: null,
      },
    ])
    assert.deepEqual(scope.grantAsk.availableProjects, [
      { name: 'App', path: 'C:/work/App', existing: true },
    ])
    assert.equal(scope.grantAsk.needsScopeSelection, true)
    const projected = module.projectTranscriptEntries([
      {
        kind: 'notice',
        id: 'err_1',
        severity: 'error',
        cause: 'out_of_credit',
        title: 'Quota exhausted',
        description: 'Daily token quota reached for codex.',
      },
      {
        kind: 'tool',
        id: 'tool_1',
        title: 'Edit src/app.ts',
        toolKind: 'edit',
        status: 'in_progress',
        description: 'Update handler',
        locations: [{ path: 'src/app.ts', line: 12 }],
        content: [
          { type: 'markdown', markdown: 'Applied 1 hunk' },
          {
            type: 'diff',
            path: 'src/app.ts',
            oldText: 'old()',
            newText: 'new()',
            hunks: [{ oldStart: 12, newStart: 12, oldText: 'old()', newText: 'new()' }],
          },
        ],
        permission: {
          requestId: 'perm_1',
          risk: 'risky',
          reason: 'Edits source file',
          options: [
            { id: 'allow_once', name: 'Allow once', kind: 'allow_once', preferred: true },
            { id: 'reject_once', name: 'Deny', kind: 'reject_once' },
          ],
        },
        permissionResult: null,
      },
      {
        kind: 'bot_delivery',
        id: 'deliv_1',
        botId: 'bot_alpha',
        requestId: 'req_1',
        title: 'Fix login redirect',
        projectName: 'web',
        projectPath: '/repo/web',
        targetHostId: null,
        branch: 'bot/fix-login',
        sessionId: 'sess_w1',
        delivery: {
          summary: 'Fixed OAuth redirect check',
          checks: [{ name: 'vitest', ok: true, count: 14 }],
          checksMs: 1200,
          rule: null,
          steps: [],
          base: 'main',
          added: 18,
          removed: 4,
          files: 2,
          reportedAt: 1_700_000_000_000,
        },
        after: null,
      },
      {
        kind: 'bot_target_access',
        id: 'ask_1',
        botId: 'bot_alpha',
        botName: 'Alpha',
        hostId: null,
        hostName: 'This computer',
        requestedProjectName: 'payments',
        requestedProjectPath: '/repo/payments',
        level: 'write',
        reason: 'Need to update webhook test',
        expiresAt: 1_900_000_000_000,
        outcome: null,
        after: null,
      },
      {
        kind: 'bot_target_access',
        id: 'ask_handoff_1',
        botId: 'bot_alpha',
        botName: 'Alpha',
        botHandle: 'alpha',
        hostId: null,
        hostName: 'This computer',
        platform: 'darwin',
        online: true,
        alreadyAuthorizedHost: true,
        requestedProjectPath: null,
        requestedProjectName: null,
        availableProjects: [],
        existingProjects: [],
        level: 'read',
        reason: 'Hand off release check',
        handoff: {
          botId: 'bot_rel',
          name: 'Release Bot',
          handle: 'release',
          text: 'Verify changelog',
        },
        expiresAt: 1_900_000_000_000,
        outcome: null,
        after: null,
      },
      {
        kind: 'bot_work_request',
        id: 'wr_1',
        workSessionId: 'sess_w1',
        workSessionTitle: 'Fix login redirect',
        workAgentId: 'codex',
        workHostId: null,
        workHostName: null,
        toolTitle: 'Run deploy script',
        toolKind: 'execute',
        locations: [{ path: 'scripts/deploy.sh', line: 5 }],
        permission: {
          requestId: 'perm_work_1',
          risk: 'risky',
          reason: 'Executes shell command',
          options: [
            { id: 'allow_once', name: 'Allow once', kind: 'allow_once', preferred: true },
            { id: 'reject_once', name: 'Deny', kind: 'reject_once' },
          ],
        },
        permissionResult: null,
        reason: 'Needs shell approval',
        after: null,
      },
      {
        kind: 'bot_change',
        id: 'chg_1',
        action: 'create',
        botId: null,
        bot: {
          name: 'QA Helper',
          handle: 'qa-helper',
          description: 'Runs smoke checks',
        },
        before: null,
        sessions: null,
        expiresAt: 1_900_000_000_000,
        outcome: null,
        after: null,
      },
    ])
    assert.equal(projected[0].kind, 'error')
    assert.equal(projected[0].title, 'Quota exhausted')
    assert.equal(projected[0].detail, 'Daily token quota reached for codex.')
    assert.equal(projected[0].cause, 'out_of_credit')
    assert.equal(projected[1].kind, 'tool')
    assert.equal(projected[1].diffs?.length, 1)
    assert.equal(projected[1].diffs?.[0].path, 'src/app.ts')
    assert.equal(projected[1].permission?.requestId, 'perm_1')
    assert.equal(projected[1].permission?.options.length, 2)
    assert.equal(projected[2].kind, 'bot_delivery')
    assert.equal(projected[2].delivery?.added, 18)
    assert.equal(projected[2].delivery?.checks?.[0]?.name, 'vitest')
    assert.equal(projected[3].kind, 'bot_target_access')
    assert.equal(projected[3].grantAsk?.targetName, 'payments')
    assert.equal(projected[3].grantAsk?.outcome, null)
    assert.equal(projected[4].kind, 'bot_target_access')
    assert.equal(projected[4].grantAsk?.askKind, 'handoff')
    assert.equal(projected[4].grantAsk?.handoffHandle, 'release')
    assert.equal(projected[5].kind, 'bot_work_request')
    assert.equal(projected[5].status, 'awaiting_permission')
    assert.equal(projected[5].permission?.requestId, 'perm_work_1')
    assert.equal(projected[5].permission?.options?.[0]?.id, 'allow_once')
    assert.equal(projected[6].kind, 'bot_change')
    assert.equal(projected[6].botChange?.op, 'create')
    assert.equal(projected[6].botChange?.summary, 'Runs smoke checks')

    // Verify liveSummary projects botId, botName, and botVisibility for bot_work sessions.
    const protoMod = await load('live-protocol.ts')
    const workWire = protoMod.liveSummary({
      id: 'sess_work_1',
      agentId: 'codex',
      projectPath: '/repo/web',
      title: 'Fix auth redirect',
      status: 'running',
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_100_000,
      permissionCount: 0,
      pinnedAt: null,
      archivedAt: null,
      origin: 'bot_work',
      parentId: null,
      bot: {
        botId: 'bot_alpha',
        role: 'work',
        botName: 'Alpha Bot',
        visibility: 'project',
      },
    })
    assert.equal(workWire.origin, 'bot_work')
    assert.equal(workWire.botId, 'bot_alpha')
    assert.equal(workWire.botName, 'Alpha Bot')
    assert.equal(workWire.botVisibility, 'project')

    const privateWire = protoMod.liveSummary({
      id: 'sess_work_2',
      agentId: 'codex',
      projectPath: '/repo/web',
      title: 'Private work',
      status: 'ready',
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_100_000,
      permissionCount: 0,
      pinnedAt: null,
      archivedAt: null,
      origin: 'bot_work',
      parentId: null,
      bot: {
        botId: 'bot_alpha',
        role: 'work',
        visibility: 'bot_private',
      },
    })
    assert.equal(privateWire.botVisibility, 'bot_private')

    // Verify setBotWorkVisibility RPC forwarding & strict validation.
    const visCalls = []
    const visSvc = new module.BotsService({
      port: {
        async request(method, params) {
          visCalls.push([method, params])
          if (method === 'sessions.setBotWorkVisibility') return undefined
          if (method === 'bots.copyAsMySession') return { session: { id: 'sess_copied_no_bot' } }
          throw new Error(`unexpected ${method}`)
        },
      },
      emit() {},
      resolveProject: (p) => String(p),
    })
    const visRes = await visSvc.handle(0, 2001, {
      action: 'setBotWorkVisibility',
      sessionId: 'sess_work_1',
      visibility: 'project',
    })
    assert.deepEqual(visRes, {
      action: 'setBotWorkVisibility',
      sessionId: 'sess_work_1',
      visibility: 'project',
    })
    assert.deepEqual(visCalls[0], [
      'sessions.setBotWorkVisibility',
      { sessionId: 'sess_work_1', visibility: 'project' },
    ])
    await assert.rejects(
      () =>
        visSvc.handle(0, 2002, {
          action: 'setBotWorkVisibility',
          sessionId: 'sess_work_1',
          visibility: 'public',
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    // copyAsMySession works even when owning botId is omitted (deleted Bot work session).
    const copiedNoBot = await visSvc.handle(0, 2003, {
      action: 'copyAsMySession',
      sessionId: 'sess_work_2',
    })
    assert.equal(copiedNoBot.sessionId, 'sess_copied_no_bot')

    // Verify external Bot account RPC forwarding, validation, and push sanitization.
    const extCalls = []
    const extEmitted = []
    const extSvc = new module.BotsService({
      port: {
        async request(method, params) {
          extCalls.push([method, params])
          if (method === 'bots.externalOptions') {
            if (params.provider === 'muse') {
              return { muse: { available: true, installed: false, version: '0.4.2' } }
            }
            return { dots: { codex: 'signed_in', email: 'dev@example.com' } }
          }
          if (method === 'bots.externalConnect') {
            return { connectId: 'conn_ext_1' }
          }
          if (method === 'bots.externalConnectCancel') return undefined
          if (method === 'bots.externalRetry') return undefined
          throw new Error(`unexpected ${method}`)
        },
      },
      emit(token, payload) {
        extEmitted.push([token, payload])
      },
      resolveProject: (p) => String(p),
    })
    const museOpts = await extSvc.handle(0, 3001, {
      action: 'externalOptions',
      provider: 'muse',
    })
    assert.deepEqual(museOpts, {
      action: 'externalOptions',
      provider: 'muse',
      options: { muse: { available: true, installed: false, version: '0.4.2' } },
    })
    const dotsOpts = await extSvc.handle(0, 3002, {
      action: 'externalOptions',
      provider: 'dots',
    })
    assert.deepEqual(dotsOpts, {
      action: 'externalOptions',
      provider: 'dots',
      options: { dots: { codex: 'signed_in', email: 'dev@example.com' } },
    })
    for (const fields of [
      { provider: 'dots' },
      { provider: 'dots', name: 'dots 2', color: 'teal', ownSignIn: true },
      { provider: 'muse', botId: 'bot_ext_1' },
    ]) {
      const connRes = await extSvc.handle(0, 3003, { action: 'externalConnect', ...fields })
      assert.deepEqual(connRes, {
        action: 'externalConnect',
        provider: fields.provider,
        connectId: 'conn_ext_1',
      })
      assert.deepEqual(extCalls.at(-1), ['bots.externalConnect', fields])
    }
    for (const data of [
      { action: 'externalOptions', provider: 'cue' },
      { action: 'externalConnect', provider: 'cue' },
      { action: 'externalConnect', provider: 'muse', ownSignIn: true },
    ]) {
      await assert.rejects(() => extSvc.handle(0, 3003, data), {
        name: 'PreviewError',
        code: 'invalid_request',
      })
    }
    await assert.rejects(
      () =>
        extSvc.handle(0, 3003, {
          action: 'externalConnect',
          provider: 'dots',
          apiKey: 'unexpected',
        }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )
    assert.equal(extCalls.length, 5)
    await assert.rejects(
      () =>
        extSvc.handle(0, 3004, {
          action: 'externalConnect',
          provider: 'unknown',
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        extSvc.handle(0, 3005, {
          action: 'externalConnect',
          provider: 'muse',
          color: 'neon',
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    assert.deepEqual(
      await extSvc.handle(0, 3006, {
        action: 'externalConnectCancel',
        connectId: 'conn_ext_1',
      }),
      { action: 'externalConnectCancel', connectId: 'conn_ext_1' },
    )
    assert.deepEqual(
      await extSvc.handle(0, 3007, {
        action: 'externalRetry',
        botId: 'bot_ext_1',
      }),
      { action: 'externalRetry', botId: 'bot_ext_1' },
    )
    extSvc.receive({
      type: 'bot.externalConnect',
      state: {
        connectId: 'conn_ext_1',
        phase: 'waiting',
        url: 'https://auth.example.com/login',
      },
    })
    extSvc.receive({
      type: 'bot.externalConnect',
      state: {
        connectId: 'conn_ext_1',
        phase: 'waiting',
        url: 'javascript:alert(1)',
      },
    })
    assert.deepEqual(extEmitted[0], [
      0,
      {
        event: 'externalConnect',
        state: {
          connectId: 'conn_ext_1',
          phase: 'waiting',
          url: 'https://auth.example.com/login',
        },
      },
    ])
    assert.deepEqual(extEmitted[1], [
      0,
      {
        event: 'externalConnect',
        state: {
          connectId: 'conn_ext_1',
          phase: 'waiting',
          url: null,
        },
      },
    ])
  })

  console.log('Live bots checks passed.')
}
