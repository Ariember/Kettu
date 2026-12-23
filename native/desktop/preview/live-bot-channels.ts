// The local main window may manage installed Bot channels and webhooks. Keys,
// connection IDs, owners' account IDs, group IDs, webhook IDs, full URLs,
// secrets, pagination cursors, test errors and pairing codes stay on the host.
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import {
  BOT_OWNER_ROLE,
  BOT_ROLE_ACCESS,
  BOT_ROLE_ID,
  botChannelRoles,
  botRoleAccess,
  botRolesToAgree,
  isBotRoleAccess,
  type BotRoleAccess,
  type PluginBotChannelRole,
} from '@shared/bot-channel-roles'
import { BOT_VIEW_CHANNEL_GROUPS, botHasMoreChats, type BotPageCursor } from '@shared/bot-paging'
import {
  BOT_CHANNEL_REPLY_CHARS,
  botChannelCeiling,
  botChannelConnection,
  botChats,
  botGrantHold,
  channelModeOf,
  formatChannelHowToAsk,
  isBotGrantLevel,
  isBotPrivate,
  type BotChannelBindingPatch,
  type BotChannelGroupState,
  type BotChannelGroupView,
  type BotChannelProject,
  type BotChannelReplyWait,
  type BotChannelView,
  type BotChat,
  type BotView,
} from '@shared/bots'
import type { BotChannelReplyEntry } from '@shared/thread'
import {
  isBotChannelReplyLength,
  isBotChannelReplySend,
  parseBotChannelKey,
  PLUGIN_BOT_CHANNEL_LIMITS,
} from '@shared/plugin-bot-channels'
import type { PluginTexts } from '@shared/plugins'
import type { ServiceContext } from './live-services'
import { liveIdentityCipher } from './live-identity-cipher'
import { copyRecoveryCodeToClipboard } from './live-account-sync'
import {
  BotWebhookController,
  WEBHOOK_OPERATIONS,
  type ProjectedWebhooks,
  type WebhookCopyKind,
  type WebhookOperation,
  type WireWebhookOpenTarget,
} from './live-bot-webhooks'
import { PreviewError, toSafeErrorCode } from './protocol'

type ChannelOperation =
  | 'list'
  | 'connect'
  | 'disconnect'
  | 'test'
  | 'pair'
  | 'binding'
  | 'shared'
  | 'replyMode'
  | 'replyLength'
  | 'maxLevel'
  | 'project'
  | 'start'
  | 'scope'
  | 'roleAccess'
  | 'groupAccess'
  | 'confirmGrant'
  | 'channelGroups'
  | 'groupOpenChat'
  | 'removeOwner'
  | 'acceptGroup'
  | 'rejectGroup'
  | 'removeGroup'
  | 'answerReply'
  | 'replyOpenChat'

type Operation = ChannelOperation | WebhookOperation

type WireReplyResult = {
  outcome: 'sent' | 'kept' | 'failed' | 'files_changed' | 'already_answered'
  edited?: boolean
  error?: string
}

type WireOpenTarget =
  | WireWebhookOpenTarget
  | {
      kind: 'channelChat'
      botId: string
      chatId: string
      sessionId: string | null
      title: string
    }

const CHANNEL_OPERATIONS = new Set<ChannelOperation>([
  'list',
  'connect',
  'disconnect',
  'test',
  'pair',
  'binding',
  'shared',
  'replyMode',
  'replyLength',
  'maxLevel',
  'project',
  'start',
  'scope',
  'roleAccess',
  'groupAccess',
  'confirmGrant',
  'channelGroups',
  'groupOpenChat',
  'removeOwner',
  'acceptGroup',
  'rejectGroup',
  'removeGroup',
  'answerReply',
  'replyOpenChat',
])

// Strictly match upstream confirmation dialogs: only destructive channel disconnect,
// webhook secret rotation and webhook deletion require explicit confirmation.
const CONFIRMED_OPERATIONS = new Set<Operation>(['disconnect', 'webhookRotate', 'webhookRemove'])

const STATES = ['connected', 'connecting', 'reconnecting', 'error', 'off'] as const
const GROUP_ORDER: Record<BotChannelGroupState, number> = { asking: 0, joined: 1, declined: 2 }
const MAX_AGE_MS = 30 * 60_000
const MAX_SCOPES = 32
const MAX_SCOPE_CHARS = 120
const MAX_GROUPS_PAGE = 50
const MAX_KEPT_GROUPS = 300

interface LoadedGroupsPage {
  groups: BotChannelGroupView[]
  chats: BotChat[]
  before: BotPageCursor | null
  exhausted: boolean
}

type Options = {
  now?: () => number
  protected?: () => Promise<boolean>
  copy?: (text: string, signal: AbortSignal) => Promise<void>
}

function check(value: unknown): asserts value {
  if (!value) throw new PreviewError('invalid_request')
}

function allowed(value: unknown): asserts value {
  if (!value) throw new PreviewError('operation_restricted')
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function safeLabel(value: unknown, fallback: string, maxLen = 80) {
  return typeof value === 'string' &&
    value.trim() &&
    value.length <= maxLen &&
    !/[\p{Cc}\p{Cf}]|:\/\/|[a-z0-9_-]{32,}/iu.test(value)
    ? value.trim()
    : fallback
}

function safeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\p{Cf}\ud800-\udfff]/gu, '')
    .trim()
  if (!cleaned || /:\/\/|[a-z0-9_-]{32,}/iu.test(cleaned)) return ''
  return cleaned.slice(0, maxLen)
}

function safeUrlDisplay(value: unknown, maxLen = 120): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 4096 || /[\p{Cc}\ud800-\udfff]/u.test(trimmed)) return null
  let parsed: URL
  try {
    parsed = new URL(trimmed)
  } catch {
    return null
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null
  const path = parsed.pathname === '/' ? '' : parsed.pathname
  const display = `${parsed.origin}${path}`
  return display.length > maxLen ? `${display.slice(0, maxLen - 1)}…` : display
}

/** Preserves multiline markdown for reply drafts while stripping disallowed control chars. */
function safeReplyBody(value: unknown): string {
  if (typeof value !== 'string') return ''
  const normalized = value.replace(/\r\n?/g, '\n')
  let out = ''
  for (const ch of normalized) {
    const cp = ch.codePointAt(0)!
    if (
      (cp >= 0x00 && cp <= 0x08) ||
      cp === 0x0b ||
      cp === 0x0c ||
      (cp >= 0x0e && cp <= 0x1f) ||
      (cp >= 0x7f && cp <= 0x9f) ||
      (cp >= 0xd800 && cp <= 0xdfff)
    ) {
      continue
    }
    out += ch
  }
  const cleaned = out.trim()
  return cleaned.length > BOT_CHANNEL_REPLY_CHARS
    ? cleaned.slice(0, BOT_CHANNEL_REPLY_CHARS)
    : cleaned
}

/** Sanitizes delivery/file-change error receipts while redacting secret-like tokens and URLs. */
function safeReceiptText(value: unknown, maxLen = 240): string {
  if (typeof value !== 'string') return ''
  const cleaned = value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\p{Cf}\ud800-\udfff]/gu, '')
    .replace(/https?:\/\/\S+/giu, '[url]')
    .replace(/[a-z0-9_-]{32,}/giu, '[redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  return cleaned.length > maxLen ? `${cleaned.slice(0, maxLen - 1)}…` : cleaned
}

function at(index: unknown, length: number) {
  check(typeof index === 'number' && Number.isSafeInteger(index) && index >= 0 && index < length)
  return index
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function projectKey(project: BotChannelProject): string {
  return `${project.hostId ?? ''}\n${project.path}`
}

function collectProjects(bot: BotView): BotChannelProject[] {
  const out: BotChannelProject[] = []
  const seen = new Set<string>()
  const add = (
    project: { hostId: string | null; path: string; name?: string } | undefined | null,
  ) => {
    if (!project || typeof project.path !== 'string' || !project.path) return
    const key = projectKey({ hostId: project.hostId, path: project.path, name: '' })
    if (seen.has(key)) return
    seen.add(key)
    const fallbackName = project.path.split(/[\\/]/).filter(Boolean).pop() ?? project.path
    out.push({
      hostId: project.hostId ?? null,
      path: project.path,
      name: safeLabel(project.name || fallbackName, 'Project', 120),
    })
  }
  for (const grant of Array.isArray(bot.grants) ? bot.grants : []) {
    if (grant && grant.kind === 'project') {
      add({ hostId: grant.hostId, path: grant.path, name: grant.name })
    }
  }
  for (const binding of Object.values(bot.channels ?? {})) {
    if (binding?.project) add(binding.project)
  }
  for (const hook of Array.isArray(bot.webhooks) ? bot.webhooks : []) {
    if (hook?.project) add(hook.project)
  }
  return out.slice(0, 64)
}

function resolveRoleAccess(
  roles: readonly PluginBotChannelRole[],
  role: string,
  binding: NonNullable<BotView['channels']>[string] | undefined,
  held: boolean,
  tookEveryone: boolean,
  chatId?: string | null,
): BotRoleAccess {
  const access = botRoleAccess({
    roles,
    role,
    settings: binding,
    chatId,
    ownerBefore: binding?.maxLevel === 'full' ? 'act' : 'ask',
    tookEveryone,
  })
  return held && access === 'act' ? 'ask' : access
}

function mergeGroups(
  latest: readonly BotChannelGroupView[],
  extra: readonly BotChannelGroupView[],
): BotChannelGroupView[] {
  const byId = new Map<string, BotChannelGroupView>()
  for (const item of extra) {
    if (item && typeof item.chatId === 'string' && item.chatId) byId.set(item.chatId, item)
  }
  for (const item of latest) {
    if (item && typeof item.chatId === 'string' && item.chatId) byId.set(item.chatId, item)
  }
  return [...byId.values()]
    .sort(
      (a, b) =>
        (GROUP_ORDER[a.state] ?? 2) - (GROUP_ORDER[b.state] ?? 2) ||
        (b.lastAt ?? b.at) - (a.lastAt ?? a.at),
    )
    .slice(0, MAX_KEPT_GROUPS)
}

function mergeGroupChats(latest: readonly BotChat[], extra: readonly BotChat[]): BotChat[] {
  const byId = new Map<string, BotChat>()
  for (const chat of [...extra, ...latest]) {
    if (!chat || typeof chat.id !== 'string' || !chat.id) continue
    const prev = byId.get(chat.id)
    if (!prev || chat.updatedAt >= prev.updatedAt) byId.set(chat.id, chat)
  }
  return [...byId.values()]
}

function groupChatsForChannel(
  bot: BotView,
  channelKey: string,
  extraChats: readonly BotChat[] | undefined,
): Map<string, { count: number; latest: BotChat }> {
  const out = new Map<string, { count: number; latest: BotChat }>()
  const merged = mergeGroupChats(botChats(bot), extraChats ?? [])
  for (const chat of merged) {
    if (chat.kind !== 'channel' || chat.archived || chat.channel?.channelKey !== channelKey) {
      continue
    }
    const chatId = chat.channel.chatId
    const prev = out.get(chatId)
    if (!prev) {
      out.set(chatId, { count: 1, latest: chat })
    } else {
      prev.count++
      if (chat.updatedAt >= prev.latest.updatedAt) prev.latest = chat
    }
  }
  return out
}

function projectChannel(
  bot: BotView,
  channel: BotChannelView,
  projects: readonly BotChannelProject[],
  groupsPage: LoadedGroupsPage | undefined,
  replyEntries: ReadonlyMap<string, BotChannelReplyEntry>,
  locale: string,
  now: number,
) {
  const key = parseBotChannelKey(channel.channelKey)
  check(key && key.pluginId === channel.pluginId && key.channelId === channel.channelId)
  const mode = channelModeOf(channel)
  const personal = mode === 'connections'
  const connection = personal ? botChannelConnection(channel, bot.id) : null
  const declared = personal ? (channel.connection?.fields ?? []) : []
  check(
    !personal ||
      (declared.length > 0 && declared.length <= PLUGIN_BOT_CHANNEL_LIMITS.connectionFields),
  )
  const translate = (texts: PluginTexts | undefined, fallback: string, maxLen = 80) =>
    safeLabel(
      texts?.[locale] ?? texts?.en ?? fallback,
      fallback ? safeLabel(fallback, '—', maxLen) : '',
      maxLen,
    )
  const translateOptional = (texts: PluginTexts | undefined, fallback?: string, maxLen = 200) =>
    safeText(texts?.[locale] ?? texts?.en ?? fallback, maxLen)

  const fields = declared.map((field) => {
    check(
      field.key &&
        !['__proto__', 'prototype', 'constructor'].includes(field.key) &&
        ['string', 'url', 'select', 'secret'].includes(field.type),
    )
    const rawValue =
      field.type === 'string' || field.type === 'url' ? connection?.fields[field.key] : undefined
    const safeValue =
      field.type === 'string' && typeof rawValue === 'string'
        ? safeLabel(rawValue, '', 80) || null
        : field.type === 'url'
          ? safeUrlDisplay(rawValue, 120)
          : null
    return {
      title: translate(field.titles, field.title),
      hint: translateOptional(field.descriptions, field.description, 160),
      secret: field.type === 'secret',
      url: field.type === 'url',
      required: field.required === true,
      kept: connection?.set.includes(field.key) === true,
      value: safeValue,
      options:
        field.type === 'select'
          ? (field.options?.map((o) => translate(o.titles, o.title)) ?? [])
          : [],
      selected:
        field.type === 'select'
          ? (field.options?.findIndex(
              (o) => o.value === (connection?.fields[field.key] ?? field.default),
            ) ?? -1)
          : -1,
    }
  })

  const binding = bot.channels?.[channel.channelKey]
  const restricted = isBotPrivate(bot)
  const enabled = binding?.enabled === true
  const grantHeld =
    botGrantHold(bot, { kind: 'channel', channelKey: channel.channelKey }) !== undefined
  const owners = connection?.owners ?? []
  const latestGroups = connection?.groups ?? []
  const sortedGroups = restricted ? [] : mergeGroups(latestGroups, groupsPage?.groups ?? [])
  const groupChats = restricted
    ? new Map<string, { count: number; latest: BotChat }>()
    : groupChatsForChannel(bot, channel.channelKey, groupsPage?.chats)
  const hasMoreGroups = !restricted
    ? groupsPage
      ? !groupsPage.exhausted && groupsPage.before !== null
      : latestGroups.length >= BOT_VIEW_CHANNEL_GROUPS
    : false

  const pendingReplies: BotChannelReplyWait[] = restricted
    ? []
    : [...(bot.channelReplies ?? [])]
        .filter((r) => r.channelKey === channel.channelKey)
        .sort((a, b) => b.createdAt - a.createdAt)
        .slice(0, 20)

  const state = personal ? (connection?.state ?? 'off') : channel.state
  const locked = restricted && (!personal || !channel.capabilities.direct)
  const pairingCode = personal ? connection?.pairingCode : channel.pairingCode
  const pairingExpiresAt =
    pairingCode && typeof pairingCode.expiresAt === 'number' && pairingCode.expiresAt > now
      ? pairingCode.expiresAt
      : null

  const projectIndex = binding?.project
    ? (() => {
        const idx = projects.findIndex((p) => projectKey(p) === projectKey(binding.project!))
        return idx >= 0 ? idx : null
      })()
    : null

  const startAgentId =
    binding?.start?.agentId &&
    isAgentId(binding.start.agentId) &&
    harnessOf(binding.start.agentId) !== 'fake-agent'
      ? binding.start.agentId
      : null

  const rawScopes = Array.isArray(binding?.scope) ? binding.scope : []
  const scopeList = rawScopes
    .map((s) => safeLabel(s, '', MAX_SCOPE_CHARS))
    .filter(Boolean)
    .slice(0, MAX_SCOPES)

  const identityLabel =
    connection?.identity && connection.identity.label !== connection.identity.id
      ? safeLabel(connection.identity.label, '', 80) || null
      : null

  const howToAsk =
    typeof channel.howToAsk === 'string' && channel.howToAsk.trim()
      ? safeText(formatChannelHowToAsk(channel.howToAsk, bot.handle || 'bot'), 120)
      : ''

  const declaredRoles: PluginBotChannelRole[] | null =
    channel.roles || connection?.roles ? botChannelRoles(channel, connection?.roles) : null
  const waitingIds = declaredRoles
    ? new Set(botRolesToAgree(declaredRoles, binding).map((r) => r.id))
    : null
  const tookEveryone = channel.capabilities.pairing === false
  const roles = declaredRoles
    ? declaredRoles.map((role) => ({
        id: role.id,
        title: translateOptional(role.title, undefined, 40),
        description: translateOptional(role.description, undefined, 160),
        defaultAccess: role.default,
        choices: role.choices ?? [...BOT_ROLE_ACCESS],
        access: resolveRoleAccess(declaredRoles, role.id, binding, grantHeld, tookEveryone),
        waiting: waitingIds?.has(role.id) === true,
      }))
    : null

  const usualReplyMode = channel.replyReview === false ? 'auto' : 'review_first'
  const ceiling = botChannelCeiling(bot, channel.channelKey)

  const entry = {
    title: translate(channel.title, channel.pluginTitle),
    shortLabel: safeLabel(channel.shortLabel, '', 12),
    mode,
    personal,
    noun: translateOptional(channel.connection?.noun, undefined, 40),
    help: translateOptional(channel.connection?.help, undefined, 240),
    howToAsk,
    identityLabel,
    enabled,
    locked,
    grantHeld,
    sharedEnabled: mode === 'shared' && channel.config.enabled === true,
    missing: channel.missingRequiredSettings.length > 0,
    active: personal ? connection?.active === true : channel.config.enabled === true && enabled,
    state: (STATES as readonly string[]).includes(state) ? state : 'error',
    connected: !!connection,
    conflict: connection?.conflict === true,
    hasErrorDetail: personal ? Boolean(connection?.detail) : Boolean(channel.detail),
    direct: channel.capabilities.direct === true,
    group: !restricted && channel.capabilities.group === true,
    scopes: !restricted && channel.capabilities.scopes === true,
    canPair:
      !locked &&
      mode !== 'legacy' &&
      channel.capabilities.pairing !== false &&
      (personal ? !!connection : channel.config.enabled === true),
    platformPairing: channel.connection?.ownerIdentity === 'platform',
    pairingExpiresAt,
    replyMode: isBotChannelReplySend(binding?.replyMode) ? binding.replyMode : usualReplyMode,
    replyLength: isBotChannelReplyLength(binding?.replyLength) ? binding.replyLength : 'summary',
    maxLevel: ceiling,
    projectIndex,
    startAgentId,
    scopeList,
    roles,
    fields,
    owners: owners.map((owner, i) => ({
      name: owner.label !== owner.id ? safeLabel(owner.label, '#' + (i + 1)) : '#' + (i + 1),
      pairedAt: nonNegInt(owner.pairedAt),
    })),
    groups: sortedGroups.map((group, i) => {
      const own = binding?.chatAccess?.[group.chatId]
      const ownAccess =
        declaredRoles && own
          ? Object.fromEntries(
              declaredRoles
                .filter((r) => Object.hasOwn(own, r.id) && isBotRoleAccess(own[r.id]))
                .map((r) => [r.id, grantHeld && own[r.id] === 'act' ? 'ask' : own[r.id]!]),
            )
          : null
      const chatInfo = groupChats.get(group.chatId)
      return {
        name: group.title !== group.chatId ? safeLabel(group.title, '#' + (i + 1)) : '#' + (i + 1),
        status:
          group.state === 'joined' ? 'joined' : group.state === 'asking' ? 'asking' : 'declined',
        at: nonNegInt(group.at),
        lastAt: group.lastAt ? nonNegInt(group.lastAt) : null,
        askText: group.state === 'asking' ? safeText(group.ask?.text, 160) : '',
        ownAccess: ownAccess && Object.keys(ownAccess).length > 0 ? ownAccess : null,
        chatCount: chatInfo?.count ?? 0,
        hasChat: group.state === 'joined' && chatInfo !== undefined,
      }
    }),
    hasMoreGroups,
    pendingReplies: pendingReplies.map((reply, i) => {
      const detail = replyEntries.get(reply.id)
      const body = safeReplyBody(detail?.body)
      const askSender = detail?.ask?.senderLabel
        ? safeLabel(detail.ask.senderLabel, '', 80) || null
        : null
      const askText = detail?.ask?.text ? safeText(detail.ask.text, 300) : ''
      const sendAs = detail?.sendAs ? safeLabel(detail.sendAs, '', 80) || null : null
      const tookMs =
        typeof detail?.tookMs === 'number' && Number.isFinite(detail.tookMs) && detail.tookMs >= 0
          ? Math.trunc(detail.tookMs)
          : null
      const files = Array.isArray(detail?.files)
        ? detail.files.slice(0, 16).map((file, fi) => ({
            name: safeLabel(file.name, 'file-' + (fi + 1), 120),
            size: nonNegInt(file.size),
            problem:
              typeof file.problem === 'string' &&
              file.problem.length > 0 &&
              file.problem.length <= 40
                ? file.problem
                : null,
          }))
        : []
      return {
        chatTitle: safeLabel(reply.chatTitle, '#' + (i + 1)),
        createdAt: nonNegInt(reply.createdAt),
        body,
        askSender,
        askText,
        sendAs,
        tookMs,
        report: detail?.report === true,
        files,
        error: safeReceiptText(detail?.error, 240),
        canOpenChat: Boolean(
          (typeof reply.chatId === 'string' && reply.chatId.length > 0) ||
          (typeof reply.sessionId === 'string' && reply.sessionId.length > 0),
        ),
      }
    }),
  }

  const signature = JSON.stringify([
    channel.channelKey,
    channel.pluginId,
    channel.title,
    mode,
    restricted,
    grantHeld,
    binding,
    channel.config,
    channel.capabilities,
    declared,
    declaredRoles?.map((r) => [r.id, r.default, r.choices]),
    connection?.id,
    connection?.identity?.id,
    connection?.connectedAt,
    connection?.set,
    owners.map((o) => o.id),
    sortedGroups.map((g) => [g.chatId, g.state, g.at, groupChats.get(g.chatId)?.latest.id ?? null]),
    pendingReplies.map((r) => r.id),
  ])

  return {
    entry,
    signature,
    channel,
    connection,
    declaredRoles,
    sortedGroups,
    groupChats,
    pendingReplies,
  }
}

type ChannelRow = ReturnType<typeof projectChannel>

interface LoadedState {
  bot: BotView
  projects: BotChannelProject[]
  channels: ChannelRow[]
  webhooks: ProjectedWebhooks
}

function credentials(row: ChannelRow, input: unknown) {
  const declared = row.channel.connection?.fields ?? []
  check(Array.isArray(input) && input.length === declared.length)
  const values: Record<string, string> = Object.create(null)
  for (const [i, field] of declared.entries()) {
    const value = input[i]
    if (value === null || value === '') {
      check(
        !field.required ||
          row.entry.fields[i]!.kept ||
          (field.type === 'select' && typeof field.default === 'string'),
      )
      continue
    }
    if (field.type === 'select') {
      const option = field.options?.[at(value, field.options?.length ?? 0)]
      check(option)
      values[field.key] = option.value
    } else {
      check(
        typeof value === 'string' &&
          value.trim().length > 0 &&
          value.length <= 4096 &&
          !/[\p{Cc}\ud800-\udfff]/u.test(value),
      )
      const trimmed = value.trim()
      if (field.type === 'url') {
        let parsed: URL
        try {
          parsed = new URL(trimmed)
        } catch {
          throw new PreviewError('invalid_request')
        }
        check(parsed.protocol === 'http:' || parsed.protocol === 'https:')
      }
      values[field.key] = trimmed
    }
  }
  check(Object.keys(values).length > 0 || row.entry.connected)
  return values
}

function parseRoleAccessPatch(
  rawAccess: unknown,
  declaredRoles: readonly PluginBotChannelRole[],
  bot: BotView,
  channel: BotChannelView,
  grantHeld: boolean,
): Record<string, BotRoleAccess> {
  check(isRecord(rawAccess))
  const access: Record<string, BotRoleAccess> = {}
  const binding = bot.channels?.[channel.channelKey]
  const tookEveryone = channel.capabilities.pairing === false
  if (!binding?.access && tookEveryone) {
    for (const role of declaredRoles) {
      if (role.id !== BOT_OWNER_ROLE) {
        access[role.id] = resolveRoleAccess(
          declaredRoles,
          role.id,
          binding,
          grantHeld,
          tookEveryone,
        )
      }
    }
  }
  let count = 0
  for (const [roleId, raw] of Object.entries(rawAccess)) {
    check(BOT_ROLE_ID.test(roleId) && isBotRoleAccess(raw))
    const declared = declaredRoles.find((r) => r.id === roleId)
    check(declared)
    allowed(!grantHeld || raw !== 'act')
    check(!declared.choices || declared.choices.includes(raw))
    access[roleId] = raw
    count++
  }
  check(count > 0)
  return access
}

function parseStartAgent(raw: unknown): { agentId: AgentId } | null {
  if (raw === null) return null
  check(typeof raw === 'string' && isAgentId(raw) && harnessOf(raw) !== 'fake-agent')
  return { agentId: raw }
}

function parseScopes(raw: unknown): string[] {
  check(Array.isArray(raw) && raw.length <= MAX_SCOPES)
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    check(typeof item === 'string' && !/[\p{Cc}\ud800-\udfff]/u.test(item))
    const trimmed = item.trim()
    if (!trimmed) continue
    check(trimmed.length <= MAX_SCOPE_CHARS)
    if (!seen.has(trimmed)) {
      seen.add(trimmed)
      out.push(trimmed)
    }
  }
  return out
}

export class BotChannelSettings {
  private readonly abort = new AbortController()
  private readonly webhooks: BotWebhookController
  private readonly groupPages = new Map<string, LoadedGroupsPage>()
  private review?: {
    botId: string
    revision: number
    channelSignatures: string[]
    webhookSignatures: string[]
    projects: BotChannelProject[]
    expires: number
  }
  private revision = 0
  private pairing?: { botId: string; revision: number; stop: AbortController }
  private writeQueue: Promise<void> = Promise.resolve()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly known: (botId: string) => boolean,
    private readonly options: Options = {},
  ) {
    this.webhooks = new BotWebhookController(
      ctx,
      () => this.now(),
      this.options.copy ?? copyRecoveryCodeToClipboard,
    )
  }

  private now() {
    return this.options.now?.() ?? Date.now()
  }

  private groupPageKey(botId: string, channelKey: string) {
    return `${botId}\n${channelKey}`
  }

  private clearBotCaches(botId?: string) {
    this.webhooks.clearBot(botId)
    if (!botId) {
      this.groupPages.clear()
      return
    }
    const prefix = `${botId}\n`
    for (const key of [...this.groupPages.keys()]) {
      if (key.startsWith(prefix)) this.groupPages.delete(key)
    }
  }

  close() {
    this.review = undefined
    this.clearBotCaches()
    this.pairing?.stop.abort()
    this.abort.abort()
  }

  cancelPairing(data: Record<string, unknown>) {
    if (Object.keys(data).some((key) => !['action', 'botId', 'revision'].includes(key)))
      throw new PreviewError('unexpected_field')
    check(
      typeof data.botId === 'string' &&
        typeof data.revision === 'number' &&
        Number.isSafeInteger(data.revision),
    )
    const match = (target?: { botId: string; revision: number }) =>
      target?.botId === data.botId && target?.revision === data.revision
    const pending = match(this.pairing) && !this.pairing?.stop.signal.aborted
    const reviewed = match(this.review)
    if (reviewed) this.review = undefined
    if (pending) this.pairing?.stop.abort()
    return { cancelled: pending || reviewed }
  }

  private assertCurrent(botId: string) {
    allowed(!this.abort.signal.aborted && this.known(botId))
  }

  private async hydrateReplyEntries(bot: BotView): Promise<Map<string, BotChannelReplyEntry>> {
    const out = new Map<string, BotChannelReplyEntry>()
    if (
      isBotPrivate(bot) ||
      !Array.isArray(bot.channelReplies) ||
      bot.channelReplies.length === 0
    ) {
      return out
    }
    const seen = new Set<string>()
    const waits: BotChannelReplyWait[] = []
    for (const item of [...bot.channelReplies].sort((a, b) => b.createdAt - a.createdAt)) {
      if (
        !item ||
        typeof item.id !== 'string' ||
        typeof item.sessionId !== 'string' ||
        !item.sessionId ||
        typeof item.entryId !== 'string' ||
        !item.entryId ||
        seen.has(item.id)
      ) {
        continue
      }
      seen.add(item.id)
      waits.push(item)
      if (waits.length >= 40) break
    }
    if (waits.length === 0) return out
    const settled = await Promise.allSettled(
      waits.map(async (wait) => {
        const entry = await this.ctx.port.request('sessions.entry', {
          sessionId: wait.sessionId,
          entryId: wait.entryId,
        })
        return { wait, entry }
      }),
    )
    const unresolved: BotChannelReplyWait[] = []
    for (const [i, res] of settled.entries()) {
      const wait = waits[i]!
      if (res.status === 'fulfilled' && res.value.entry?.kind === 'bot_channel_reply') {
        out.set(wait.id, res.value.entry)
      } else {
        unresolved.push(wait)
      }
    }
    if (unresolved.length > 0) {
      // Fallback to `sessions.snapshot` (deduplicated per session) when a host does not serve
      // `sessions.entry` or the waiting card must be unpacked from the session's entry list.
      const bySession = new Map<string, BotChannelReplyWait[]>()
      for (const wait of unresolved) {
        const list = bySession.get(wait.sessionId)
        if (list) list.push(wait)
        else bySession.set(wait.sessionId, [wait])
      }
      const snapshots = await Promise.allSettled(
        [...bySession.keys()].map(async (sessionId) => ({
          sessionId,
          snapshot: await this.ctx.port.request('sessions.snapshot', { sessionId }),
        })),
      )
      for (const res of snapshots) {
        if (res.status !== 'fulfilled') continue
        const entries = res.value.snapshot?.entries
        if (!Array.isArray(entries)) continue
        const sessionWaits = bySession.get(res.value.sessionId) ?? []
        for (const wait of sessionWaits) {
          const match = entries.find(
            (entry): entry is BotChannelReplyEntry =>
              entry?.kind === 'bot_channel_reply' &&
              (entry.id === wait.entryId || entry.replyId === wait.id),
          )
          if (match) out.set(wait.id, match)
        }
      }
    }
    return out
  }

  private async load(botId: string): Promise<LoadedState> {
    this.assertCurrent(botId)
    const [bot, channels] = await Promise.all([
      this.ctx.port.request('bots.get', { botId }),
      this.ctx.port.request('bots.channelsList', undefined),
    ])
    this.assertCurrent(botId)
    check(bot.id === botId && Array.isArray(channels) && channels.length <= 128)
    const [replyEntries] = await Promise.all([
      this.hydrateReplyEntries(bot),
      this.webhooks.primeRequests(bot),
    ])
    this.assertCurrent(botId)
    const locale = this.ctx.locale()
    const projects = collectProjects(bot)
    const now = this.now()
    return {
      bot,
      projects,
      channels: channels.map((channel) =>
        projectChannel(
          bot,
          channel,
          projects,
          this.groupPages.get(this.groupPageKey(botId, channel.channelKey)),
          replyEntries,
          locale,
          now,
        ),
      ),
      webhooks: this.webhooks.project(bot, projects),
    }
  }

  private validateRequest(data: Record<string, unknown>) {
    const op = data.operation as Operation
    check(
      CHANNEL_OPERATIONS.has(op as ChannelOperation) ||
        WEBHOOK_OPERATIONS.has(op as WebhookOperation),
    )
    const needsIndex = op !== 'list' && op !== 'webhookCreate' && op !== 'webhookDismissSecret'
    const keys = [
      'action',
      'operation',
      'botId',
      ...(op === 'list' ? [] : ['revision']),
      ...(needsIndex ? ['index'] : []),
      ...(CONFIRMED_OPERATIONS.has(op) ? ['confirmed'] : []),
      ...(op === 'connect' ? ['fields', 'access', 'start'] : []),
      ...([
        'binding',
        'shared',
        'replyMode',
        'replyLength',
        'maxLevel',
        'project',
        'start',
        'scope',
        'roleAccess',
      ].includes(op)
        ? ['value']
        : []),
      ...([
        'removeOwner',
        'acceptGroup',
        'rejectGroup',
        'removeGroup',
        'groupOpenChat',
        'replyOpenChat',
        'webhookOpenSession',
      ].includes(op)
        ? ['item']
        : []),
      ...(op === 'groupAccess' ? ['item', 'value'] : []),
      ...(op === 'answerReply' ? ['item', 'value', 'text'] : []),
      ...(op === 'webhookCreate' ? ['webhook'] : []),
      ...(op === 'webhookUpdate' ? ['changes'] : []),
      ...(op === 'webhookCopy' ? ['kind'] : []),
    ]
    if (Object.keys(data).some((k) => !keys.includes(k))) throw new PreviewError('unexpected_field')
    check(typeof data.botId === 'string' && data.botId.length > 0)
    return { op, botId: data.botId }
  }

  private runSerialized<T>(fn: () => Promise<T>): Promise<T> {
    const prev = this.writeQueue
    let release!: () => void
    this.writeQueue = new Promise<void>((resolve) => {
      release = resolve
    })
    return prev.then(fn).finally(release)
  }

  async handle(data: Record<string, unknown>) {
    try {
      const { op, botId } = this.validateRequest(data)
      this.assertCurrent(botId)
      const isConcurrentSafe = op === 'list' || op === 'pair'
      if (isConcurrentSafe) {
        return await this.execute(op, botId, data)
      }
      return await this.runSerialized(() => this.execute(op, botId, data))
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async execute(op: Operation, botId: string, data: Record<string, unknown>) {
    this.assertCurrent(botId)
    if (this.review && this.review.botId !== botId) {
      this.clearBotCaches(this.review.botId)
    }
    const protectedStore = await (this.options.protected?.() ??
      (!liveIdentityCipher.plainText() && liveIdentityCipher.available()))
    let loaded = await this.load(botId)
    const extra: {
      createdWebhookIndex?: number
      copied?: WebhookCopyKind
      testResult?: 'ok' | 'conflict' | 'failed'
      testLabel?: string
      replyResult?: WireReplyResult
      openTarget?: WireOpenTarget
    } = {}

    if (op !== 'list') {
      const prior = this.review
      allowed(
        prior &&
          data.revision === prior.revision &&
          prior.expires > this.now() &&
          prior.botId === botId,
      )
      if (CONFIRMED_OPERATIONS.has(op)) {
        allowed(data.confirmed === true)
      }

      if (WEBHOOK_OPERATIONS.has(op as WebhookOperation)) {
        const res = await this.changeWebhook(botId, loaded, prior, op as WebhookOperation, data)
        if (res.copied) extra.copied = res.copied
        if (res.openTarget) extra.openTarget = res.openTarget
        this.review = undefined
        if (op !== 'webhookCopy' && op !== 'webhookOpenSession') {
          loaded = await this.load(botId)
        }
      } else {
        const index = at(data.index, loaded.channels.length)
        const row = loaded.channels[index]!
        if (row.signature !== prior.channelSignatures[index]) throw new PreviewError('conflict')
        this.review = undefined
        const res = await this.changeChannel(
          botId,
          loaded.bot,
          row,
          prior.projects,
          op as Exclude<ChannelOperation, 'list'>,
          data,
          protectedStore,
        )
        if (res.testResult) extra.testResult = res.testResult
        if (res.testLabel) extra.testLabel = res.testLabel
        if (res.replyResult) extra.replyResult = res.replyResult
        if (res.openTarget) extra.openTarget = res.openTarget
        if (op !== 'groupOpenChat' && op !== 'replyOpenChat') {
          loaded = await this.load(botId)
          if (res.conflictReplyId && extra.replyResult) {
            const stillWaiting = (loaded.bot.channelReplies ?? []).some(
              (r) => r.id === res.conflictReplyId,
            )
            extra.replyResult = {
              ...extra.replyResult,
              outcome: stillWaiting ? 'files_changed' : 'already_answered',
            }
          }
        }
      }
    }

    this.assertCurrent(botId)
    const revision = ++this.revision
    this.review = {
      botId,
      revision,
      channelSignatures: loaded.channels.map((row) => row.signature),
      webhookSignatures: loaded.webhooks.rows.map((row) => row.signature),
      projects: loaded.projects,
      expires: this.now() + MAX_AGE_MS,
    }
    if (op === 'webhookCreate' && loaded.webhooks.snapshot.madeSecret) {
      extra.createdWebhookIndex = loaded.webhooks.snapshot.madeSecret.webhookIndex
    }
    return {
      botId,
      revision,
      protectedStore,
      privateBot: isBotPrivate(loaded.bot),
      projects: loaded.projects.map((p) => ({ name: p.name, remote: p.hostId !== null })),
      channels: loaded.channels.map((row) => row.entry),
      webhooks: loaded.webhooks.snapshot,
      ...extra,
    }
  }

  private async changeWebhook(
    botId: string,
    loaded: LoadedState,
    prior: NonNullable<BotChannelSettings['review']>,
    op: WebhookOperation,
    data: Record<string, unknown>,
  ): Promise<{ copied?: WebhookCopyKind; openTarget?: WireWebhookOpenTarget }> {
    if (op === 'webhookDismissSecret') {
      this.webhooks.clearSecret(botId)
      return {}
    }
    if (op === 'webhookCreate') {
      await this.webhooks.create(botId, loaded.webhooks, prior.projects, data.webhook)
      return {}
    }
    const index = at(data.index, loaded.webhooks.rows.length)
    const row = loaded.webhooks.rows[index]!
    if (row.signature !== prior.webhookSignatures[index]) throw new PreviewError('conflict')
    switch (op) {
      case 'webhookUpdate':
        await this.webhooks.update(botId, row, prior.projects, data.changes)
        return {}
      case 'webhookRotate':
        await this.webhooks.rotate(botId, loaded.webhooks, row)
        return {}
      case 'webhookRemove':
        await this.webhooks.remove(botId, row)
        return {}
      case 'webhookConfirmGrant':
        await this.webhooks.confirmGrant(botId, row)
        return {}
      case 'webhookCalls':
        await this.webhooks.loadMoreCalls(botId, row, loaded.bot.webhookDeliveries)
        return {}
      case 'webhookOpenSession': {
        const openTarget = await this.webhooks.resolveDeliverySession(botId, row, data.item)
        return { openTarget }
      }
      case 'webhookCopy': {
        const copied = await this.webhooks.copyValue(
          botId,
          loaded.webhooks,
          row,
          data.kind,
          this.abort.signal,
        )
        return { copied }
      }
    }
  }

  private async loadMoreChannelGroups(botId: string, row: ChannelRow): Promise<void> {
    const channelKey = row.channel.channelKey
    const key = this.groupPageKey(botId, channelKey)
    const existing = this.groupPages.get(key)
    let before: BotPageCursor | null = existing?.before ?? null
    if (!existing) {
      const latest = row.connection?.groups ?? []
      const oldest = [...latest].sort(
        (a, b) => (a.lastAt ?? a.at) - (b.lastAt ?? b.at) || (a.chatId < b.chatId ? -1 : 1),
      )[0]
      if (oldest) before = { at: oldest.lastAt ?? oldest.at, id: oldest.chatId }
    } else if (existing.exhausted || !existing.before) {
      return
    }
    const result = await this.ctx.port.request('bots.channelGroups', {
      botId,
      channelKey,
      ...(before ? { before } : {}),
      limit: MAX_GROUPS_PAGE,
    })
    const received = Array.isArray(result.groups) ? result.groups : []
    const receivedChats = Array.isArray(result.chats) ? result.chats : []
    const nextBefore =
      result.before &&
      typeof result.before.at === 'number' &&
      Number.isFinite(result.before.at) &&
      typeof result.before.id === 'string' &&
      result.before.id.length > 0
        ? { at: result.before.at, id: result.before.id }
        : null
    const merged = mergeGroups(existing?.groups ?? [], received)
    const mergedChats = mergeGroupChats(existing?.chats ?? [], receivedChats)
    this.groupPages.set(key, {
      groups: merged,
      chats: mergedChats,
      before: nextBefore,
      exhausted: nextBefore === null || merged.length >= MAX_KEPT_GROUPS,
    })
  }

  private async changeChannel(
    botId: string,
    bot: BotView,
    row: ChannelRow,
    projects: readonly BotChannelProject[],
    op: Exclude<ChannelOperation, 'list'>,
    data: Record<string, unknown>,
    protectedStore: boolean,
  ): Promise<{
    testResult?: 'ok' | 'conflict' | 'failed'
    testLabel?: string
    replyResult?: WireReplyResult
    conflictReplyId?: string
    openTarget?: WireOpenTarget
  }> {
    const { entry, channel, connection, declaredRoles, sortedGroups, groupChats, pendingReplies } =
      row
    const channelKey = channel.channelKey
    const target = { botId, channelKey }
    const route = entry.personal ? target : { channelKey }
    const port = this.ctx.port
    allowed(entry.mode !== 'legacy')
    allowed(
      !entry.locked ||
        op === 'disconnect' ||
        op === 'removeOwner' ||
        (op === 'binding' && data.value === false),
    )
    switch (op) {
      case 'connect': {
        allowed(protectedStore && entry.personal)
        const creds = credentials(row, data.fields)
        const hasInitialBind = data.access !== undefined || data.start !== undefined
        if (hasInitialBind) {
          allowed(!entry.connected)
          const initialBinding: BotChannelBindingPatch = {}
          if (data.access !== undefined) {
            allowed(declaredRoles !== null && !isBotPrivate(bot))
            initialBinding.access = parseRoleAccessPatch(
              data.access,
              declaredRoles,
              bot,
              channel,
              entry.grantHeld,
            )
          }
          if (data.start !== undefined) {
            initialBinding.start = parseStartAgent(data.start)
          }
          // Save initial role permissions and start agent before connecting so choices are
          // active before the first inbound message arrives (matches upstream CredentialsDialog).
          await port.request('bots.channelBind', { ...target, binding: initialBinding })
        }
        await port.request('bots.channelConnect', {
          ...target,
          credentials: creds,
        })
        return {}
      }
      case 'disconnect':
        allowed(entry.personal && connection)
        await port.request('bots.channelDisconnect', target)
        this.groupPages.delete(this.groupPageKey(botId, channelKey))
        return {}
      case 'test': {
        allowed(entry.personal ? !!connection : !entry.missing)
        const result = await port.request('bots.channelTest', route)
        if (result.conflict) return { testResult: 'conflict' }
        if (!result.ok) return { testResult: 'failed' }
        const testLabel = safeLabel(result.label, '', 80) || undefined
        return testLabel ? { testResult: 'ok', testLabel } : { testResult: 'ok' }
      }
      case 'pair': {
        allowed(entry.canPair)
        const stop = new AbortController()
        this.pairing = { botId, revision: data.revision as number, stop }
        try {
          const pairing = await port.request('bots.channelPairStart', route)
          this.assertCurrent(botId)
          allowed(
            !stop.signal.aborted && /^\d{6}$/.test(pairing.code) && pairing.expiresAt > this.now(),
          )
          await (this.options.copy ?? copyRecoveryCodeToClipboard)(
            '/pair ' + pairing.code,
            stop.signal,
          )
        } finally {
          this.pairing = undefined
        }
        return {}
      }
      case 'binding':
        check(typeof data.value === 'boolean')
        allowed(!entry.personal || connection || !data.value)
        await port.request('bots.channelBind', { ...target, binding: { enabled: data.value } })
        return {}
      case 'shared':
        check(typeof data.value === 'boolean')
        allowed(entry.mode === 'shared' && (!data.value || !entry.missing))
        await port.request('bots.channelConfigure', { channelKey, config: { enabled: data.value } })
        return {}
      case 'replyMode':
        check(isBotChannelReplySend(data.value))
        allowed(entry.group || (!isBotPrivate(bot) && entry.roles !== null && entry.connected))
        await port.request('bots.channelBind', { ...target, binding: { replyMode: data.value } })
        return {}
      case 'replyLength':
        check(isBotChannelReplyLength(data.value))
        allowed(entry.group)
        await port.request('bots.channelBind', { ...target, binding: { replyLength: data.value } })
        return {}
      case 'maxLevel':
        check(isBotGrantLevel(data.value))
        allowed(!entry.personal || !!connection)
        await port.request('bots.channelBind', { ...target, binding: { maxLevel: data.value } })
        return {}
      case 'confirmGrant': {
        allowed(entry.grantHeld)
        await port.request('bots.grantConfirm', {
          botId,
          grant: { kind: 'channel', channelKey },
        })
        return {}
      }
      case 'project': {
        allowed(entry.group && (!entry.personal || !!connection))
        const project = data.value === null ? null : projects[at(data.value, projects.length)]!
        const binding: BotChannelBindingPatch = { project }
        await port.request('bots.channelBind', { ...target, binding })
        return {}
      }
      case 'start': {
        allowed(!entry.personal || !!connection)
        const binding: BotChannelBindingPatch = { start: parseStartAgent(data.value) }
        await port.request('bots.channelBind', { ...target, binding })
        return {}
      }
      case 'scope': {
        allowed(entry.scopes && (!entry.personal || !!connection))
        const scope = parseScopes(data.value)
        await port.request('bots.channelBind', { ...target, binding: { scope } })
        return {}
      }
      case 'roleAccess': {
        allowed(declaredRoles !== null && (!entry.personal || !!connection))
        const access = parseRoleAccessPatch(
          data.value,
          declaredRoles,
          bot,
          channel,
          entry.grantHeld,
        )
        await port.request('bots.channelBind', { ...target, binding: { access } })
        return {}
      }
      case 'groupAccess': {
        allowed(declaredRoles !== null && entry.group && connection?.groups)
        const group = sortedGroups[at(data.item, sortedGroups.length)]!
        const chatId = group.chatId
        let chatPatch: Record<string, BotRoleAccess | null> | null
        if (data.value === null) {
          chatPatch = null
        } else {
          check(isRecord(data.value))
          chatPatch = {}
          let count = 0
          for (const [roleId, raw] of Object.entries(data.value)) {
            check(BOT_ROLE_ID.test(roleId))
            const declared = declaredRoles.find((r) => r.id === roleId)
            check(declared)
            if (raw === null) {
              chatPatch[roleId] = null
            } else {
              check(isBotRoleAccess(raw))
              allowed(!entry.grantHeld || raw !== 'act')
              check(!declared.choices || declared.choices.includes(raw))
              chatPatch[roleId] = raw
            }
            count++
          }
          check(count > 0)
        }
        await port.request('bots.channelBind', {
          ...target,
          binding: { chatAccess: { [chatId]: chatPatch } },
        })
        return {}
      }
      case 'channelGroups': {
        allowed(entry.group && entry.connected)
        await this.loadMoreChannelGroups(botId, row)
        return {}
      }
      case 'groupOpenChat': {
        allowed(entry.group && entry.connected)
        const group = sortedGroups[at(data.item, sortedGroups.length)]!
        allowed(group.state === 'joined')
        let latest = groupChats.get(group.chatId)?.latest
        if (!latest && botHasMoreChats(bot, 'open')) {
          await this.loadMoreChannelGroups(botId, row)
          const refreshed = groupChatsForChannel(
            bot,
            channelKey,
            this.groupPages.get(this.groupPageKey(botId, channelKey))?.chats,
          )
          latest = refreshed.get(group.chatId)?.latest
        }
        if (!latest || typeof latest.id !== 'string' || !latest.id) {
          throw new PreviewError('not_found')
        }
        const sessionId =
          typeof latest.sessionId === 'string' &&
          latest.sessionId.length > 0 &&
          !/[\p{Cc}\ud800-\udfff]/u.test(latest.sessionId)
            ? latest.sessionId
            : null
        return {
          openTarget: {
            kind: 'channelChat',
            botId,
            chatId: latest.id,
            sessionId,
            title: safeLabel(latest.title, safeLabel(group.title, 'Chat'), 120),
          },
        }
      }
      case 'removeOwner': {
        allowed(connection)
        const ownerId = connection.owners[at(data.item, connection.owners.length)]!.id
        await port.request('bots.channelOwnerUnbind', { ...target, ownerId })
        return {}
      }
      case 'acceptGroup':
      case 'rejectGroup':
      case 'removeGroup': {
        allowed(entry.group && (connection?.groups || sortedGroups.length > 0))
        const group = sortedGroups[at(data.item, sortedGroups.length)]!
        const chatId = group.chatId
        if (op === 'removeGroup') {
          const binding = bot.channels?.[channelKey]
          if (declaredRoles && binding?.chatAccess?.[chatId]) {
            await port.request('bots.channelBind', {
              ...target,
              binding: { chatAccess: { [chatId]: null } },
            })
          }
          await port.request('bots.channelGroupRemove', { ...target, chatId })
          const page = this.groupPages.get(this.groupPageKey(botId, channelKey))
          if (page) {
            page.groups = page.groups.filter((g) => g.chatId !== chatId)
            page.chats = page.chats.filter((c) => c.channel?.chatId !== chatId)
          }
        } else {
          if (op === 'rejectGroup') allowed(group.state === 'asking')
          else allowed(group.state === 'asking' || group.state === 'declined')
          await port.request('bots.channelGroupAnswer', {
            ...target,
            chatId,
            join: op === 'acceptGroup',
          })
        }
        return {}
      }
      case 'answerReply': {
        allowed(pendingReplies.length > 0)
        check(data.value === 'send' || data.value === 'keep')
        const reply = pendingReplies[at(data.item, pendingReplies.length)]!
        let editedText: string | undefined
        if (data.text !== undefined) {
          check(data.value === 'send')
          check(typeof data.text === 'string' && !/[\ud800-\udfff]/u.test(data.text))
          const trimmed = data.text.trim()
          check(trimmed.length > 0 && trimmed.length <= BOT_CHANNEL_REPLY_CHARS)
          editedText = trimmed
        }
        try {
          await port.request('bots.channelReplyAnswer', {
            botId,
            replyId: reply.id,
            action: data.value,
            ...(editedText !== undefined ? { text: editedText } : {}),
          })
        } catch (error) {
          const code =
            error && typeof error === 'object' && 'code' in error
              ? (error as { code?: unknown }).code
              : undefined
          const safeError = safeReceiptText(
            error instanceof Error ? error.message : String(error),
            240,
          )
          if (code === 'agent_unavailable') {
            return {
              replyResult: {
                outcome: 'failed',
                ...(safeError ? { error: safeError } : {}),
              },
            }
          }
          if (code === 'conflict') {
            return {
              replyResult: {
                outcome: 'already_answered',
                ...(safeError ? { error: safeError } : {}),
              },
              conflictReplyId: reply.id,
            }
          }
          throw error
        }
        return {
          replyResult: {
            outcome: data.value === 'send' ? 'sent' : 'kept',
            ...(editedText !== undefined ? { edited: true } : {}),
          },
        }
      }
      case 'replyOpenChat': {
        allowed(pendingReplies.length > 0)
        const reply = pendingReplies[at(data.item, pendingReplies.length)]!
        const chatId =
          typeof reply.chatId === 'string' &&
          reply.chatId.length > 0 &&
          !/[\p{Cc}\ud800-\udfff]/u.test(reply.chatId)
            ? reply.chatId
            : ''
        const sessionId =
          typeof reply.sessionId === 'string' &&
          reply.sessionId.length > 0 &&
          !/[\p{Cc}\ud800-\udfff]/u.test(reply.sessionId)
            ? reply.sessionId
            : null
        allowed(chatId.length > 0 || sessionId !== null)
        return {
          openTarget: {
            kind: 'channelChat',
            botId,
            chatId,
            sessionId,
            title: safeLabel(reply.chatTitle, 'Chat', 120),
          },
        }
      }
    }
  }
}
