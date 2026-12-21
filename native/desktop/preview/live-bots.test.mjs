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

export async function verifyLiveBots(BotsService) {
  const registeredProject = path.resolve('registered-bot-project')
  const secondProject = path.resolve('second-bot-project')
  const calls = []
  const emitted = []
  let failList = false
  let handleTakenError = false
  let roleConflictError = false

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
        path: '/private/extra-folder',
        name: 'extra',
        level: 'read',
      },
    ],
    limits: {
      maxConcurrent: 2,
      maxDaily: 10,
      timeLimitMinutes: 30,
      maxUnattendedRounds: 3,
    },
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
    roleMarkdown: 'You coordinate releases without force-pushing.',
    roleHash: ROLE_HASH,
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

  const makePortError = (code, reason) => {
    const err = new Error(RAW_ERR)
    err.name = 'PortRequestError'
    err.code = code
    err.data = reason ? { reason } : undefined
    // Match PortRequestError prototype check fallback by returning real code via toSafeErrorCode or class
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
          case 'bots.create': {
            if (handleTakenError) {
              throw makePortError('conflict', 'handle_taken')
            }
            const created = makeBotView({
              id: 'bot_created',
              name: params.name,
              handle: params.handle,
              agentId: params.agentId,
              avatar: params.avatar,
              grants: params.grants ?? [],
              chatLevel: params.chatLevel ?? 'read',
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
              ...(params.changes.avatar !== undefined ? { avatar: params.changes.avatar } : {}),
              ...(params.changes.grants !== undefined ? { grants: params.changes.grants } : {}),
              ...(params.changes.chatLevel !== undefined
                ? { chatLevel: params.changes.chatLevel }
                : {}),
              ...(params.changes.roleMarkdown !== undefined
                ? { roleMarkdown: params.changes.roleMarkdown }
                : {}),
              ...(params.changes.paused !== undefined ? { paused: params.changes.paused } : {}),
            }
            botStore.set(updated.id, updated)
            return updated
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
            const newChat = {
              id: 'chat_user_new',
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
            const current = botStore.get(params.botId)
            const updated = {
              ...current,
              chats: current.chats.map((c) =>
                c.id === params.chatId ? { ...c, title: params.title } : c,
              ),
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.archiveChat': {
            const current = botStore.get(params.botId)
            const wasDefault = current.defaultChatId === params.chatId
            const chats = current.chats.map((c) =>
              c.id === params.chatId ? { ...c, archived: true } : c,
            )
            const nextDefault = wasDefault
              ? chats.find((c) => !c.archived && c.kind !== 'channel')
              : null
            const updated = {
              ...current,
              chats,
              ...(wasDefault
                ? {
                    defaultChatId: nextDefault?.id ?? null,
                    mainSessionId: nextDefault?.sessionId ?? null,
                  }
                : {}),
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.restoreChat': {
            const current = botStore.get(params.botId)
            const updated = {
              ...current,
              chats: current.chats.map((c) =>
                c.id === params.chatId ? { ...c, archived: false } : c,
              ),
            }
            botStore.set(updated.id, updated)
            return updated
          }
          case 'bots.setDefaultChat': {
            const current = botStore.get(params.botId)
            const target = current.chats.find((c) => c.id === params.chatId)
            const updated = {
              ...current,
              defaultChatId: params.chatId,
              mainSessionId: target?.sessionId ?? null,
            }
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
            const current = botStore.get(params.botId)
            const updated = {
              ...current,
              chats: current.chats.map((c) =>
                c.id === params.chatId ? { ...c, sessionId: 'sess_bot_user_2' } : c,
              ),
            }
            botStore.set(updated.id, updated)
            return { sessionId: 'sess_bot_user_2', bot: updated }
          }
          case 'bots.cancelRequest': {
            const current = reqStore.get(params.requestId)
            const updated = { ...current, status: 'cancelled' }
            reqStore.set(updated.id, updated)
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
      assert.ok(!serialized.includes(SSH_SERVER), 'Emitted event leaked SSH server')
      emitted.push({ id, data })
    },
  }

  const service = new BotsService(ctx)

  // 1. Strict request whitelist validation — invalid inputs must never hit host port.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'delete', botId: 'bot_alpha' }, 'unsupported_op'],
    [{ action: 'deleteChat', botId: 'bot_alpha', chatId: 'chat_main_1' }, 'unsupported_op'],
    [{ action: 'dispatch', botId: 'bot_alpha' }, 'unsupported_op'],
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
        name: 'Bad Full',
        handle: 'bad-full',
        agentId: 'codex',
        chatLevel: 'full',
      },
      'operation_restricted',
    ],
    [
      {
        action: 'create',
        name: 'Bad Grant Full',
        handle: 'bad-grant',
        agentId: 'codex',
        projectGrants: [{ path: registeredProject, level: 'full' }],
      },
      'operation_restricted',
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
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
    assert.equal(calls.length, before, `Rejected input called host: ${JSON.stringify(bad)}`)
  }

  // 2. List strictly projects safe fields: strips channels, webhooks, tokens, SSH IDs, raw errors, fake-agent.
  calls.length = 0
  const listRes = await service.handle(0, 2, { action: 'list' })
  const listJson = JSON.stringify(listRes)
  assert.ok(!listJson.includes(SECRET_TOKEN), 'List leaked secret token')
  assert.ok(!listJson.includes(CHANNEL_KEY), 'List leaked channel key')
  assert.ok(!listJson.includes(WEBHOOK_URL), 'List leaked webhook URL')
  assert.ok(!listJson.includes(SSH_SERVER), 'List leaked SSH server ID')
  assert.ok(!listJson.includes('123456'), 'List leaked pairing code')
  assert.ok(!listJson.includes('owner-secret-123'), 'List leaked ownerIds')
  assert.ok(!listJson.includes('-100999999'), 'List leaked external chatId')
  assert.ok(!listJson.includes('/private/extra-folder'), 'List leaked extra folder path')
  assert.ok(!listJson.includes('fake-agent'), 'List leaked fake-agent bot')
  assert.ok(!listJson.includes('req_orphan'), 'List leaked orphan request')

  assert.equal(listRes.action, 'list')
  assert.equal(listRes.bots.length, 1)
  assert.equal(listRes.bots[0].id, 'bot_alpha')
  assert.equal(listRes.bots[0].projectGrants.length, 1)
  assert.equal(listRes.bots[0].otherGrantCount, 2)
  assert.equal(listRes.bots[0].chats.length, 2, 'External channel chat must not appear in chats')
  assert.equal(listRes.bots[0].channelChatCount, 1)
  assert.deepEqual(listRes.bots[0].channels, [
    { shortLabel: 'TG', title: 'Telegram', state: 'connected', enabled: true, conflict: false },
  ])
  assert.equal(listRes.requests.length, 1)
  assert.equal(listRes.requests[0].sourceKind, 'channel')
  assert.equal(listRes.requests[0].errorKind, 'auth')

  // 3. Create defaults to safe read-only chatLevel and validates project grants.
  calls.length = 0
  const createRes = await service.handle(0, 3, {
    action: 'create',
    name: 'QA Helper',
    handle: 'qa-helper',
    palette: 'sage',
    agentId: 'codex',
    roleMarkdown: 'Run unit tests and summarize.',
    projectGrants: [{ path: registeredProject, level: 'write' }],
  })
  assert.equal(createRes.action, 'create')
  assert.equal(createRes.bot.chatLevel, 'read', 'Create must default to read-only, never full')
  const createCall = calls.find(([m]) => m === 'bots.create')
  assert.equal(createCall[1].chatLevel, 'read')
  assert.equal(createCall[1].channels, undefined)
  assert.equal(createCall[1].ownerPermissionMode, undefined)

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
          path: '/private/extra-folder',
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
  assert.equal(renameRes.bot.chatLevel, 'full')
  assert.equal(renameRes.bot.projectGrants[0].level, 'full')
  assert.equal(renameRes.bot.otherGrantCount, 2)
  const renameCall = calls.find(([m]) => m === 'bots.update')
  assert.deepEqual(renameCall[1].changes, { name: 'Release Shepherd Renamed' })

  // 4b. Incremental grantChanges updates one project while preserving existing full local grant
  // and non-local/SSH/folder grants; role update requires caller's loaded roleHash.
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
    roleMarkdown: 'Updated role text.',
    expectedRoleHash: ROLE_HASH,
    grantChanges: { set: [{ path: secondProject, level: 'commands' }] },
  })
  assert.equal(updateRes.action, 'update')
  assert.equal(updateRes.bot.name, 'Release Shepherd v2')
  assert.equal(updateRes.bot.projectGrants.length, 2)
  assert.equal(
    updateRes.bot.projectGrants.find((g) => g.path === registeredProject)?.level,
    'full',
    'Existing full local project grant must be preserved when adding another project',
  )
  assert.equal(updateRes.bot.projectGrants.find((g) => g.path === secondProject)?.level, 'commands')
  assert.equal(updateRes.bot.otherGrantCount, 2, 'Non-local/SSH/folder grants must be preserved')
  const updateCall = calls.find(([m]) => m === 'bots.update')
  assert.equal(updateCall[1].changes.expectedRoleHash, ROLE_HASH)
  assert.equal(updateCall[1].changes.grants.length, 4)

  // Verify stale caller expectedRoleHash is forwarded verbatim even if host now has a newer roleHash.
  const NEW_HASH = 'b'.repeat(64)
  botStore.set('bot_alpha', { ...botStore.get('bot_alpha'), roleHash: NEW_HASH })
  calls.length = 0
  await service.handle(0, 42, {
    action: 'update',
    botId: 'bot_alpha',
    roleMarkdown: 'Concurrent edit check.',
    expectedRoleHash: ROLE_HASH,
  })
  const hashCall = calls.find(([m]) => m === 'bots.update')
  assert.equal(
    hashCall[1].changes.expectedRoleHash,
    ROLE_HASH,
    'Must forward caller expectedRoleHash, never fresh bots.get roleHash',
  )

  // Avatar packs may omit a palette. Renames preserve the pack and never expose its files.
  const avatar = {
    kind: 'pack',
    packId: 'origami',
    avatarId: 'cat',
    mode: 'fullBleed',
    file: 'private-pack.webp',
  }
  botStore.set('bot_alpha', { ...botStore.get('bot_alpha'), avatar })
  const pack = await service.handle(0, 43, {
    action: 'update',
    botId: 'bot_alpha',
    name: 'Pack Bot',
  })
  assert.equal(pack.bot.avatar.isImage, true)
  assert.equal(pack.bot.avatar.palette, 'fox')
  assert.equal(JSON.stringify(pack.bot).includes(avatar.file), false)
  assert.deepEqual(botStore.get('bot_alpha').avatar, avatar)
  const preset = await service.handle(0, 44, {
    action: 'update',
    botId: 'bot_alpha',
    preset: 'fox',
  })
  assert.deepEqual(preset.bot.avatar, { kind: 'preset', preset: 'fox', palette: 'fox' })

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

  // 6. Explicit user chat flow: sendMain, newChat, sendChat, and channel-chat blocking.
  calls.length = 0
  const sendMainRes = await service.handle(0, 8, {
    action: 'sendChat',
    botId: 'bot_alpha',
    text: 'Summarize open work',
  })
  assert.equal(sendMainRes.action, 'sendChat')
  assert.equal(sendMainRes.sessionId, 'sess_bot_main_1')
  assert.equal(
    calls.some(([m]) => m === 'bots.sendMain'),
    true,
  )

  const newChatRes = await service.handle(0, 9, { action: 'newChat', botId: 'bot_alpha' })
  assert.equal(newChatRes.chatId, 'chat_user_new')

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

  await assert.rejects(
    () =>
      service.handle(0, 11, {
        action: 'sendChat',
        botId: 'bot_alpha',
        chatId: 'chat_chan_1',
        text: 'Try sending into external channel',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 6b. Multi-chat management: rename, setDefault, archive, read-only archived history, restore.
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
  assert.equal(setDefRes.bot.chats.find((c) => c.id === 'chat_user_2')?.isDefault, true)

  // External channel chat management is forbidden.
  await assert.rejects(
    () =>
      service.handle(0, 112, {
        action: 'renameChat',
        botId: 'bot_alpha',
        chatId: 'chat_chan_1',
        title: 'Nope',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 113, {
        action: 'setDefaultChat',
        botId: 'bot_alpha',
        chatId: 'chat_chan_1',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  const archRes = await service.handle(0, 114, {
    action: 'archiveChat',
    botId: 'bot_alpha',
    chatId: 'chat_user_2',
  })
  assert.equal(archRes.bot.chats.find((c) => c.id === 'chat_user_2')?.archived, true)

  // Archived chat cannot be sent to, set as default, or archived twice, but its history is readable (readOnly).
  await assert.rejects(
    () =>
      service.handle(0, 115, {
        action: 'sendChat',
        botId: 'bot_alpha',
        chatId: 'chat_user_2',
        text: 'Blocked while archived',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 116, {
        action: 'setDefaultChat',
        botId: 'bot_alpha',
        chatId: 'chat_user_2',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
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
  await assert.rejects(
    () =>
      service.handle(0, 119, {
        action: 'restoreChat',
        botId: 'bot_alpha',
        chatId: 'chat_user_2',
      }),
    { name: 'PreviewError', code: 'conflict' },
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
  assert.equal(mainHist.entries.length, 4) // u1, t1, a1, err1 (u_internal hidden)
  assert.equal(mainHist.entries[3].text, 'turn_failed')

  const workHist = await service.handle(0, 13, {
    action: 'chatHistory',
    botId: 'bot_alpha',
    sessionId: 'sess_bot_work_1',
  })
  assert.equal(workHist.readOnly, true)

  // Ownership violation: cannot read unrelated session or channel session.
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'chatHistory',
        botId: 'bot_alpha',
        sessionId: 'sess_chan_secret',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'chatHistory',
        botId: 'bot_created',
        sessionId: 'sess_bot_main_1',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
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

  // 10. Push events emit sanitized updates, project channelStates safely, and stop after close().
  emitted.length = 0
  service.receive({ type: 'bot.changed', bot: makeBotView({ name: 'Pushed Name' }) })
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
  service.receive({ type: 'bot.removed', botId: 'bot_created' })
  assert.deepEqual(
    emitted.map((e) => e.data.event),
    [
      'botChanged',
      'channelStates',
      'requestChanged',
      'chatUpdated',
      'requestsRemoved',
      'botRemoved',
    ],
  )
  assert.deepEqual(emitted[1].data.byBot.bot_alpha, [
    {
      shortLabel: 'TG',
      title: 'Telegram',
      state: 'reconnecting',
      enabled: true,
      conflict: true,
    },
  ])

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
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-bots.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveBots(module.BotsService)
  console.log('Live bots checks passed.')
}
