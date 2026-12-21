// Live bots service for GPUI --live mode. Exposes validated Bot list, detail, create/update,
// pause/resume, work inspection/cancellation, and explicit user-initiated chat turns with
// strict credential-free field projection (zero channel configs, webhook URLs, or secrets).
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import {
  BOT_AVATAR_PALETTES,
  BOT_AVATAR_PRESETS,
  BOT_CHAT_TITLE_CHARS,
  BOT_DESCRIPTION_CHARS,
  BOT_HANDLE_RE,
  BOT_NAME_CHARS,
  BOT_ROLE_CHARS,
  botChats,
  botDefaultChat,
  isBotGrantLevel,
  type BotAvatar,
  type BotAvatarPalette,
  type BotAvatarPreset,
  type BotChanges,
  type BotChannelConnectionState,
  type BotChannelView,
  type BotChat,
  type BotDraft,
  type BotGrant,
  type BotGrantLevel,
  type BotRequest,
  type BotRequestSourceKind,
  type BotRequestStatus,
  type BotStatus,
  type BotView,
} from '@shared/bots'
import { PortRequestError } from '@shared/port-rpc'
import type { SessionSnapshot, SessionStatus, ThreadEntry, UserContent } from '@shared/thread'
import type { ServiceContext } from './live-services'
import { BotChannelSettings } from './live-bot-channels'
import { parseEntryId, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_PROJECT_GRANTS = 50
const MAX_CHAT_TEXT_CHARS = 32_768
const MAX_TRANSCRIPT_ENTRIES = 60
const MAX_ENTRY_TEXT_CHARS = 8_000
const MAX_SUMMARY_CHARS = 400
const MAX_LIST_BOTS = 200
const MAX_LIST_REQUESTS = 300
const ROLE_HASH_RE = /^[a-f0-9]{64}$/

const SAFE_GRANT_LEVELS = new Set<BotGrantLevel>(['read', 'write', 'commands'])
const PALETTE_SET = new Set<string>(BOT_AVATAR_PALETTES)
const PRESET_SET = new Set<string>(BOT_AVATAR_PRESETS)

const REQUEST_STATUSES = new Set<BotRequestStatus>([
  'received',
  'queued',
  'waiting_host',
  'running',
  'waiting_user',
  'approval_timeout',
  'delivered',
  'failed',
  'cancelled',
  'expired',
])

const SOURCE_KINDS = new Set<BotRequestSourceKind>([
  'main',
  'mention',
  'handoff',
  'channel',
  'routine',
  'webhook',
])

const BOT_STATUSES = new Set<BotStatus>(['needs_you', 'running', 'paused', 'idle'])
const CHANNEL_STATES = new Set<BotChannelConnectionState>([
  'off',
  'connecting',
  'connected',
  'reconnecting',
  'error',
])

const LIST_KEYS = new Set(['action'])
const GET_KEYS = new Set(['action', 'botId'])
const CREATE_KEYS = new Set([
  'action',
  'name',
  'handle',
  'description',
  'palette',
  'preset',
  'agentId',
  'roleMarkdown',
  'chatLevel',
  'projectGrants',
])
const UPDATE_KEYS = new Set([
  'action',
  'botId',
  'name',
  'handle',
  'description',
  'palette',
  'preset',
  'agentId',
  'roleMarkdown',
  'expectedRoleHash',
  'chatLevel',
  'grantChanges',
])
const GRANT_CHANGES_KEYS = new Set(['set', 'remove'])
const PAUSE_KEYS = new Set(['action', 'botId', 'paused'])
const NEW_CHAT_KEYS = new Set(['action', 'botId'])
const CHAT_ID_KEYS = new Set(['action', 'botId', 'chatId'])
const RENAME_CHAT_KEYS = new Set(['action', 'botId', 'chatId', 'title'])
const SEND_CHAT_KEYS = new Set(['action', 'botId', 'chatId', 'text'])
const HISTORY_KEYS = new Set(['action', 'botId', 'sessionId'])
const CANCEL_REQ_KEYS = new Set(['action', 'botId', 'requestId'])
const GRANT_INPUT_KEYS = new Set(['path', 'level'])

export type SafeBotGrantLevel = 'read' | 'write' | 'commands'

export type WireBotErrorKind =
  'usage_limit' | 'worktree' | 'auth' | 'api' | 'timeout' | 'session_lost' | 'expired' | 'failed'

export interface WireBotAvatar {
  kind: 'preset' | 'monogram'
  preset?: BotAvatarPreset
  text?: string
  palette: BotAvatarPalette
  isImage?: true
}

export interface WireBotProjectGrant {
  path: string
  name: string
  level: BotGrantLevel
}

export interface WireBotLimits {
  maxConcurrent: number | null
  maxDaily: number | null
  timeLimitMinutes: number | null
  maxUnattendedRounds: number | null
}

export interface WireBotChat {
  id: string
  kind: 'main' | 'user'
  sessionId: string | null
  title: string
  isDefault: boolean
  archived: boolean
  level: BotGrantLevel | null
  createdAt: number
  updatedAt: number
}

export interface WireBotChannelStatus {
  shortLabel: string
  title: string
  state: BotChannelConnectionState
  enabled: boolean
  conflict: boolean
}

export interface WireBot {
  id: string
  name: string
  handle: string
  description: string
  avatar: WireBotAvatar
  agentId: string
  model: string | null
  effort: string | null
  paused: boolean
  status: BotStatus
  unread: boolean
  roleMarkdown: string
  roleHash: string | null
  chatLevel: BotGrantLevel | null
  projectGrants: WireBotProjectGrant[]
  otherGrantCount: number
  mainSessionId: string | null
  defaultChatId: string | null
  chats: WireBotChat[]
  channelChatCount: number
  channels: WireBotChannelStatus[]
  activeCount: number
  needsYouCount: number
  pendingHostCount: number
  todayCount: number
  memoryCount: number
  limits: WireBotLimits
  lastActivityAt: number | null
  createdAt: number
  updatedAt: number
}

export interface WireBotRequest {
  id: string
  botId: string
  title: string
  status: BotRequestStatus
  sourceKind: BotRequestSourceKind
  projectName: string
  workspace: boolean
  extraFolder: boolean
  remoteHost: boolean
  agentId: string
  level: BotGrantLevel | null
  sessionId: string | null
  summary: string | null
  errorKind: WireBotErrorKind | null
  createdAt: number
  updatedAt: number
  startedAt: number | null
  endedAt: number | null
  archived: boolean
}

export interface WireTranscriptEntry {
  kind: 'user' | 'agent' | 'tool' | 'notice' | 'error'
  id: string
  text: string
  title?: string
  status?: string
  streaming?: boolean
  at: number | null
}

interface ParsedProjectGrant {
  path: string
  level: SafeBotGrantLevel
}

interface ParsedGrantChanges {
  set: ParsedProjectGrant[]
  remove: string[]
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'get'; botId: string }
  | {
      action: 'create'
      name: string
      handle: string
      description?: string
      palette: BotAvatarPalette
      preset: BotAvatarPreset
      agentId: AgentId
      roleMarkdown: string
      chatLevel: SafeBotGrantLevel
      projectGrants: ParsedProjectGrant[]
    }
  | {
      action: 'update'
      botId: string
      name?: string
      handle?: string
      description?: string
      palette?: BotAvatarPalette
      preset?: BotAvatarPreset
      agentId?: AgentId
      roleMarkdown?: string
      expectedRoleHash?: string
      chatLevel?: SafeBotGrantLevel
      grantChanges?: ParsedGrantChanges
    }
  | { action: 'setPaused'; botId: string; paused: boolean }
  | { action: 'newChat'; botId: string }
  | { action: 'renameChat'; botId: string; chatId: string; title: string }
  | { action: 'archiveChat'; botId: string; chatId: string }
  | { action: 'restoreChat'; botId: string; chatId: string }
  | { action: 'setDefaultChat'; botId: string; chatId: string }
  | { action: 'sendChat'; botId: string; chatId?: string; text: string }
  | { action: 'chatHistory'; botId: string; sessionId: string }
  | { action: 'cancelRequest'; botId: string; requestId: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function isForbiddenMultilineCode(code: number): boolean {
  // Allow tab (0x09), LF (0x0a), CR (0x0d); forbid NUL, other C0/C1 controls, and DEL.
  return (
    code <= 0x08 ||
    code === 0x0b ||
    code === 0x0c ||
    (code >= 0x0e && code <= 0x1f) ||
    (code >= 0x7f && code <= 0x9f)
  )
}

function hasMultilineForbidden(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < value.length ? value.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        i++
        continue
      }
      return true
    }
    if ((code >= 0xdc00 && code <= 0xdfff) || isForbiddenMultilineCode(code)) {
      return true
    }
  }
  return false
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optNonNegInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function safeId(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function isRealAgent(agentId: unknown): agentId is AgentId {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

function folderBasename(projectPath: string): string {
  const trimmed = projectPath.replace(/[\\/]+$/, '')
  if (!trimmed) return projectPath
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return sep >= 0 ? trimmed.slice(sep + 1) || trimmed : trimmed
}

function cleanSingleLine(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
    .slice(0, maxLen)
}

function cleanMultiline(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const normalized = value.replace(/\r\n/g, '\n')
  if (!hasMultilineForbidden(normalized)) return normalized.slice(0, maxLen)
  let out = ''
  for (let i = 0; i < normalized.length && out.length < maxLen; i++) {
    const code = normalized.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < normalized.length ? normalized.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += normalized.slice(i, i + 2)
        i++
      }
      continue
    }
    if ((code >= 0xdc00 && code <= 0xdfff) || isForbiddenMultilineCode(code)) {
      continue
    }
    out += normalized[i]!
  }
  return out.slice(0, maxLen)
}

function parseSafeGrantLevel(value: unknown): SafeBotGrantLevel {
  if (value === 'full') throw new PreviewError('operation_restricted')
  if (typeof value !== 'string' || !SAFE_GRANT_LEVELS.has(value as BotGrantLevel)) {
    throw new PreviewError('invalid_request')
  }
  return value as SafeBotGrantLevel
}

function parsePalette(value: unknown): BotAvatarPalette {
  if (typeof value !== 'string' || !PALETTE_SET.has(value)) {
    throw new PreviewError('invalid_request')
  }
  return value as BotAvatarPalette
}

function parsePreset(value: unknown): BotAvatarPreset {
  if (typeof value !== 'string' || !PRESET_SET.has(value)) {
    throw new PreviewError('invalid_request')
  }
  return value as BotAvatarPreset
}

function parseName(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > BOT_NAME_CHARS) throw new PreviewError('invalid_request')
  return trimmed
}

function parseHandle(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const normalized = value.trim().toLowerCase()
  if (!BOT_HANDLE_RE.test(normalized)) throw new PreviewError('invalid_request')
  return normalized
}

function parseDescription(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  return value.trim().slice(0, BOT_DESCRIPTION_CHARS)
}

function parseRoleMarkdown(value: unknown): string {
  if (typeof value !== 'string' || value.length > BOT_ROLE_CHARS || hasMultilineForbidden(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseProjectGrants(
  raw: unknown,
  resolveProject: (path: unknown) => string,
): ParsedProjectGrant[] {
  if (!Array.isArray(raw) || raw.length > MAX_PROJECT_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedProjectGrant[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, GRANT_INPUT_KEYS)
    const level = item.level === undefined ? 'read' : parseSafeGrantLevel(item.level)
    let path: string
    try {
      path = resolveProject(item.path)
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'project_unavailable'))
    }
    if (!seen.has(path)) {
      seen.add(path)
      out.push({ path, level })
    }
  }
  return out
}

function parseGrantChanges(
  raw: unknown,
  resolveProject: (path: unknown) => string,
): ParsedGrantChanges {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, GRANT_CHANGES_KEYS)
  const set = raw.set === undefined ? [] : parseProjectGrants(raw.set, resolveProject)
  const remove: string[] = []
  if (raw.remove !== undefined) {
    if (!Array.isArray(raw.remove) || raw.remove.length > MAX_PROJECT_GRANTS) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<string>()
    for (const item of raw.remove) {
      if (
        typeof item !== 'string' ||
        !item ||
        item.length > 32_768 ||
        hasControlOrSurrogate(item)
      ) {
        throw new PreviewError('invalid_request')
      }
      if (!seen.has(item)) {
        seen.add(item)
        remove.push(item)
      }
    }
  }
  if (set.length === 0 && remove.length === 0) throw new PreviewError('invalid_request')
  return { set, remove }
}

function classifyBotError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (
    error instanceof PortRequestError ||
    (error instanceof Error && error.name === 'PortRequestError' && 'code' in error)
  ) {
    const portErr = error as { code: unknown; data?: unknown }
    const data = isRecord(portErr.data) ? portErr.data : null
    const reason = typeof data?.reason === 'string' ? data.reason : null
    if (reason === 'handle_taken' || reason === 'role_conflict') return 'conflict'
    if (reason === 'invalid_handle' || reason === 'invalid_name' || reason === 'unsafe_folder') {
      return 'invalid_request'
    }
    if (reason === 'agent_unusable') return 'agent_unavailable'
    if (reason === 'not_found') return 'not_found'
    if (portErr.code === 'conflict') return 'conflict'
  }
  return toSafeErrorCode(error, fallback)
}

function projectAvatar(avatar: BotAvatar | undefined, fallbackName: string): WireBotAvatar {
  if (avatar?.kind === 'preset') {
    const palette: BotAvatarPalette = PALETTE_SET.has(avatar.palette) ? avatar.palette : 'fox'
    const preset: BotAvatarPreset = PRESET_SET.has(avatar.preset) ? avatar.preset : 'fox'
    return { kind: 'preset', preset, palette }
  }
  if (avatar?.kind === 'monogram') {
    const palette: BotAvatarPalette = PALETTE_SET.has(avatar.palette) ? avatar.palette : 'fox'
    const text = cleanSingleLine(avatar.text, 4) || fallbackName.slice(0, 1).toUpperCase() || 'B'
    return { kind: 'monogram', text, palette }
  }
  // Never expose local filesystem avatar file names or image paths on the wire.
  const initial = cleanSingleLine(fallbackName, 2).slice(0, 1).toUpperCase() || 'B'
  return {
    kind: 'monogram',
    text: initial,
    palette:
      avatar?.kind === 'pack' && avatar.palette && PALETTE_SET.has(avatar.palette)
        ? avatar.palette
        : 'fox',
    ...(avatar?.kind === 'image' || avatar?.kind === 'pack' ? { isImage: true as const } : {}),
  }
}

interface SanitizedChannelMeta {
  shortLabel: string
  title: string
  mode: 'shared' | 'connections'
  sharedState: BotChannelConnectionState
  sharedEnabled: boolean
  perBot: Map<string, { state: BotChannelConnectionState; active: boolean; conflict: boolean }>
}

function safeChannelState(value: unknown): BotChannelConnectionState {
  return typeof value === 'string' && CHANNEL_STATES.has(value as BotChannelConnectionState)
    ? (value as BotChannelConnectionState)
    : 'off'
}

function sanitizeChannelViews(
  channels: readonly BotChannelView[] | undefined,
  locale: string,
): Map<string, SanitizedChannelMeta> {
  const out = new Map<string, SanitizedChannelMeta>()
  if (!Array.isArray(channels)) return out
  for (const ch of channels.slice(0, 32)) {
    if (!ch || typeof ch.channelKey !== 'string' || !ch.channelKey) continue
    const rawTitle =
      (isRecord(ch.title) && typeof ch.title[locale] === 'string' ? ch.title[locale] : null) ??
      (isRecord(ch.title) && typeof ch.title.en === 'string' ? ch.title.en : null) ??
      ch.pluginTitle
    const title = cleanSingleLine(rawTitle, 40) || 'Channel'
    const shortLabel = cleanSingleLine(ch.shortLabel, 12) || title.slice(0, 4).toUpperCase()
    const mode = ch.mode === 'connections' ? 'connections' : 'shared'
    const perBot = new Map<
      string,
      { state: BotChannelConnectionState; active: boolean; conflict: boolean }
    >()
    if (Array.isArray(ch.connections)) {
      for (const conn of ch.connections.slice(0, MAX_LIST_BOTS)) {
        if (!conn || typeof conn.botId !== 'string' || !conn.botId) continue
        perBot.set(conn.botId, {
          state: safeChannelState(conn.state),
          active: conn.active === true,
          conflict: conn.conflict === true,
        })
      }
    }
    out.set(ch.channelKey, {
      shortLabel,
      title,
      mode,
      sharedState: safeChannelState(ch.state),
      sharedEnabled: ch.config?.enabled === true,
      perBot,
    })
  }
  return out
}

function projectBotChannels(
  bot: BotView,
  channelMeta: ReadonlyMap<string, SanitizedChannelMeta>,
): WireBotChannelStatus[] {
  const bindings = isRecord(bot.channels) ? bot.channels : {}
  const keys = new Set<string>(Object.keys(bindings))
  for (const [key, meta] of channelMeta) {
    if (meta.perBot.has(bot.id)) keys.add(key)
  }
  const out: WireBotChannelStatus[] = []
  for (const key of keys) {
    const meta = channelMeta.get(key)
    if (!meta) continue
    const rawBinding = bindings[key]
    const boundEnabled = isRecord(rawBinding) && rawBinding.enabled === true
    if (meta.mode === 'connections') {
      const conn = meta.perBot.get(bot.id)
      if (!conn && !boundEnabled) continue
      out.push({
        shortLabel: meta.shortLabel,
        title: meta.title,
        state: conn ? conn.state : 'off',
        enabled: conn ? conn.active : false,
        conflict: conn ? conn.conflict : false,
      })
    } else if (boundEnabled) {
      out.push({
        shortLabel: meta.shortLabel,
        title: meta.title,
        state: meta.sharedEnabled ? meta.sharedState : 'off',
        enabled: meta.sharedEnabled,
        conflict: false,
      })
    }
    if (out.length >= 16) break
  }
  return out
}

function projectBot(
  bot: BotView,
  channelMeta: ReadonlyMap<string, SanitizedChannelMeta> = new Map(),
): WireBot | null {
  if (typeof bot.id !== 'string' || !bot.id || hasControlOrSurrogate(bot.id)) return null
  if (!isRealAgent(bot.agentId)) return null
  const name = cleanSingleLine(bot.name, BOT_NAME_CHARS) || 'Bot'
  const handle = typeof bot.handle === 'string' && BOT_HANDLE_RE.test(bot.handle) ? bot.handle : ''
  const status: BotStatus = BOT_STATUSES.has(bot.status)
    ? bot.status
    : bot.paused
      ? 'paused'
      : 'idle'

  const projectGrants: WireBotProjectGrant[] = []
  let otherGrantCount = 0
  for (const grant of Array.isArray(bot.grants) ? bot.grants : []) {
    if (
      grant &&
      grant.kind === 'project' &&
      grant.hostId === null &&
      typeof grant.path === 'string' &&
      grant.path.length > 0 &&
      !hasControlOrSurrogate(grant.path) &&
      isBotGrantLevel(grant.level)
    ) {
      projectGrants.push({
        path: grant.path,
        name: cleanSingleLine(grant.name, 120) || folderBasename(grant.path),
        level: grant.level,
      })
    } else if (grant) {
      otherGrantCount++
    }
  }

  const allChats = botChats(bot)
  const defaultChat = botDefaultChat(bot)
  const activeChats: WireBotChat[] = []
  const archivedChats: WireBotChat[] = []
  let channelChatCount = 0
  for (const chat of allChats) {
    if (chat.kind === 'channel') {
      if (!chat.archived) channelChatCount++
      continue
    }
    if (typeof chat.id !== 'string' || !chat.id || hasControlOrSurrogate(chat.id)) continue
    const sessionId =
      typeof chat.sessionId === 'string' && chat.sessionId && !hasControlOrSurrogate(chat.sessionId)
        ? chat.sessionId
        : null
    const archived = chat.archived === true
    const wireChat: WireBotChat = {
      id: chat.id,
      kind: chat.kind === 'main' ? 'main' : 'user',
      sessionId,
      title: cleanSingleLine(chat.title, BOT_CHAT_TITLE_CHARS),
      isDefault: !archived && defaultChat?.id === chat.id,
      archived,
      level: isBotGrantLevel(chat.level) ? chat.level : null,
      createdAt: nonNegInt(chat.createdAt),
      updatedAt: nonNegInt(chat.updatedAt),
    }
    if (archived) archivedChats.push(wireChat)
    else activeChats.push(wireChat)
  }
  activeChats.sort((a, b) => Number(b.isDefault) - Number(a.isDefault) || b.updatedAt - a.updatedAt)
  archivedChats.sort((a, b) => b.updatedAt - a.updatedAt)
  const chats = [...activeChats.slice(0, 50), ...archivedChats.slice(0, 30)]

  const mainSessionId =
    typeof bot.mainSessionId === 'string' &&
    bot.mainSessionId &&
    !hasControlOrSurrogate(bot.mainSessionId)
      ? bot.mainSessionId
      : null
  const roleHash =
    typeof bot.roleHash === 'string' && ROLE_HASH_RE.test(bot.roleHash) ? bot.roleHash : null

  return {
    id: bot.id,
    name,
    handle,
    description: cleanSingleLine(bot.description, BOT_DESCRIPTION_CHARS),
    avatar: projectAvatar(bot.avatar, name),
    agentId: bot.agentId,
    model: bot.model ? cleanSingleLine(bot.model, 160) || null : null,
    effort: bot.effort ? cleanSingleLine(bot.effort, 40) || null : null,
    paused: bot.paused === true,
    status,
    unread: bot.unread === true,
    roleMarkdown: cleanMultiline(bot.roleMarkdown, BOT_ROLE_CHARS),
    roleHash,
    chatLevel: isBotGrantLevel(bot.chatLevel) ? bot.chatLevel : null,
    projectGrants: projectGrants.slice(0, MAX_PROJECT_GRANTS),
    otherGrantCount,
    mainSessionId,
    defaultChatId: defaultChat?.id ?? null,
    chats,
    channelChatCount,
    channels: projectBotChannels(bot, channelMeta),
    activeCount: nonNegInt(bot.activeCount),
    needsYouCount: nonNegInt(bot.needsYouCount),
    pendingHostCount: nonNegInt(bot.pendingHostCount),
    todayCount: nonNegInt(bot.todayCount),
    memoryCount: nonNegInt(bot.memoryCount),
    limits: {
      maxConcurrent: optNonNegInt(bot.limits?.maxConcurrent),
      maxDaily: optNonNegInt(bot.limits?.maxDaily),
      timeLimitMinutes: optNonNegInt(bot.limits?.timeLimitMinutes),
      maxUnattendedRounds: optNonNegInt(bot.limits?.maxUnattendedRounds),
    },
    lastActivityAt: optNonNegInt(bot.lastActivityAt),
    createdAt: nonNegInt(bot.createdAt),
    updatedAt: nonNegInt(bot.updatedAt),
  }
}

const USAGE_LIMIT_RE =
  /usage limit|rate limit|quota|too many requests|\b429\b|billing|credit balance|limit has been reached/i
const WORKTREE_RE = /git worktree|worktree|branch .* already|already checked out/i
const AUTH_RE =
  /unauthorized|invalid api key|authentication|bearer|invalid[\s_-]?token|expired[\s_-]?token|not logged in|sign in|login required|\b401\b|\b403\b|permission denied|access denied/i
const API_RE =
  /badrequesterror|openaiexception|anthropicerror|apierror|econnrefused|etimedout|enotfound|network error|fetch failed|status code 5\d\d|\b50[0234]\b|bad request|invalid_request_error/i
const TIMEOUT_RE = /timed?\s*out|timeout|deadline exceeded/i
const SESSION_LOST_RE =
  /work session no longer exists|work session closed before finishing|before its work session started|session not found/i

function classifyRequestErrorKind(req: BotRequest): WireBotErrorKind | null {
  if (req.status === 'approval_timeout') return 'timeout'
  if (req.status === 'expired') return 'expired'
  if (req.status !== 'failed') return null
  const text = typeof req.error === 'string' ? req.error : ''
  if (SESSION_LOST_RE.test(text) || req.sessionId === null) return 'session_lost'
  if (USAGE_LIMIT_RE.test(text)) return 'usage_limit'
  if (WORKTREE_RE.test(text)) return 'worktree'
  if (AUTH_RE.test(text)) return 'auth'
  if (API_RE.test(text)) return 'api'
  if (TIMEOUT_RE.test(text)) return 'timeout'
  return 'failed'
}

function projectRequest(req: BotRequest): WireBotRequest | null {
  if (typeof req.id !== 'string' || !req.id || hasControlOrSurrogate(req.id)) return null
  if (typeof req.botId !== 'string' || !req.botId || hasControlOrSurrogate(req.botId)) return null
  if (!isRealAgent(req.agentId)) return null
  const status: BotRequestStatus = REQUEST_STATUSES.has(req.status) ? req.status : 'failed'
  const sourceKind: BotRequestSourceKind = SOURCE_KINDS.has(req.source?.kind)
    ? req.source.kind
    : 'main'
  const remoteHost = req.targetHostId !== null
  const errorKind = classifyRequestErrorKind(req)
  // Only expose a local sessionId for watch-only transcript inspection when usable.
  const sessionId =
    !remoteHost &&
    errorKind !== 'session_lost' &&
    typeof req.sessionId === 'string' &&
    req.sessionId &&
    !hasControlOrSurrogate(req.sessionId)
      ? req.sessionId
      : null

  return {
    id: req.id,
    botId: req.botId,
    title: cleanSingleLine(req.title, 180) || 'Work',
    status,
    sourceKind,
    projectName:
      cleanSingleLine(req.projectName, 120) ||
      (req.workspace ? '' : folderBasename(req.projectPath || '')),
    workspace: req.workspace === true,
    extraFolder: req.extraFolder === true,
    remoteHost,
    agentId: req.agentId,
    level: isBotGrantLevel(req.level) ? req.level : null,
    sessionId,
    summary: req.summary ? cleanMultiline(req.summary, MAX_SUMMARY_CHARS).trim() || null : null,
    errorKind,
    createdAt: nonNegInt(req.createdAt),
    updatedAt: nonNegInt(req.updatedAt),
    startedAt: optNonNegInt(req.startedAt),
    endedAt: optNonNegInt(req.endedAt),
    archived: req.archivedAt !== null && req.archivedAt !== undefined,
  }
}

function extractUserText(content: readonly UserContent[]): string {
  const parts: string[] = []
  for (const item of content) {
    if (item.type === 'text' && typeof item.text === 'string' && item.text.trim()) {
      parts.push(item.text)
    } else if (item.type === 'ref' && item.ref.kind === 'link') {
      parts.push(cleanSingleLine(item.ref.name, 120))
    } else if (item.type === 'ref' && item.ref.kind === 'attachment') {
      parts.push(cleanSingleLine(item.ref.attachment.name, 120))
    }
  }
  return cleanMultiline(parts.join('\n'), MAX_ENTRY_TEXT_CHARS).trim()
}

export function projectTranscriptEntries(entries: readonly ThreadEntry[]): WireTranscriptEntry[] {
  const out: WireTranscriptEntry[] = []
  const slice = entries.slice(-MAX_TRANSCRIPT_ENTRIES)
  for (const entry of slice) {
    const id = typeof entry.id === 'string' && !hasControlOrSurrogate(entry.id) ? entry.id : ''
    if (!id) continue
    switch (entry.kind) {
      case 'user': {
        // Hide internal host-injected prompts and external channel metadata.
        if (entry.approval || entry.kettu) continue
        const text = extractUserText(entry.content)
        if (!text) continue
        out.push({ kind: 'user', id, text, at: optNonNegInt(entry.at) })
        break
      }
      case 'agent': {
        const text = cleanMultiline(entry.markdown, MAX_ENTRY_TEXT_CHARS).trim()
        if (!text && !entry.streaming) continue
        out.push({
          kind: 'agent',
          id,
          text,
          streaming: entry.streaming === true,
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'tool': {
        // Project only safe tool title and status; never raw input, output, paths or diffs.
        const title = cleanSingleLine(entry.title, 120) || 'Tool'
        const status = cleanSingleLine(entry.status, 32) || 'completed'
        out.push({ kind: 'tool', id, text: title, title, status, at: null })
        break
      }
      case 'notice': {
        if (entry.severity === 'error' || entry.cause === 'turn_failed') {
          out.push({ kind: 'error', id, text: entry.cause ?? 'turn_failed', at: null })
        } else {
          const title = cleanSingleLine(entry.title, 120) || 'Notice'
          out.push({ kind: 'notice', id, text: title, at: null })
        }
        break
      }
      case 'bot_dispatch': {
        const title = cleanSingleLine(entry.title, 120) || 'Work'
        const status = REQUEST_STATUSES.has(entry.status) ? entry.status : 'running'
        out.push({ kind: 'tool', id, text: title, title, status, at: null })
        break
      }
      case 'bot_work_request': {
        const title = cleanSingleLine(entry.toolTitle, 120) || 'Approval'
        out.push({ kind: 'notice', id, text: title, at: null })
        break
      }
      default:
        break
    }
  }
  return out
}

const SESSION_STATUSES = new Set<SessionStatus>([
  'starting',
  'running',
  'awaiting_permission',
  'ready',
  'closed',
  'failed',
  'auth_required',
])

function safeSessionStatus(status: unknown): SessionStatus {
  return typeof status === 'string' && SESSION_STATUSES.has(status as SessionStatus)
    ? (status as SessionStatus)
    : 'closed'
}

export class BotsService {
  private readonly bots = new Map<string, WireBot>()
  private readonly botChannelKeys = new Map<string, Set<string>>()
  private channelMeta = new Map<string, SanitizedChannelMeta>()
  private readonly requests = new Map<string, WireBotRequest>()
  private readonly sessionToBot = new Map<string, string>()
  private closing = false

  private readonly channels?: BotChannelSettings
  constructor(
    private readonly ctx: ServiceContext,
    localSettings = false,
  ) {
    if (localSettings)
      this.channels = new BotChannelSettings(ctx, (id) => !this.closing && this.bots.has(id))
  }

  private locale(): string {
    return typeof this.ctx.locale === 'function' ? this.ctx.locale() : 'en'
  }

  private trackBot(bot: BotView): WireBot | null {
    const projected = projectBot(bot, this.channelMeta)
    if (!projected) return null
    this.bots.set(projected.id, projected)
    const keys = new Set<string>()
    if (isRecord(bot.channels)) {
      for (const [key, binding] of Object.entries(bot.channels)) {
        if (isRecord(binding) && binding.enabled === true) keys.add(key)
      }
    }
    this.botChannelKeys.set(projected.id, keys)
    if (projected.mainSessionId) {
      this.sessionToBot.set(projected.mainSessionId, projected.id)
    }
    for (const chat of projected.chats) {
      if (chat.sessionId) this.sessionToBot.set(chat.sessionId, projected.id)
    }
    return projected
  }

  private trackRequest(req: BotRequest): WireBotRequest | null {
    const projected = projectRequest(req)
    if (!projected) return null
    this.requests.set(projected.id, projected)
    if (projected.sessionId) {
      this.sessionToBot.set(projected.sessionId, projected.botId)
    }
    return projected
  }

  private removeBot(botId: string): void {
    this.bots.delete(botId)
    this.botChannelKeys.delete(botId)
    for (const [reqId, req] of this.requests) {
      if (req.botId === botId) this.requests.delete(reqId)
    }
    for (const [sessionId, owner] of this.sessionToBot) {
      if (owner === botId) this.sessionToBot.delete(sessionId)
    }
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const { action } = data
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    switch (action) {
      case 'list':
        assertAllowedKeys(data, LIST_KEYS)
        return { action: 'list' }
      case 'get':
        assertAllowedKeys(data, GET_KEYS)
        return { action: 'get', botId: safeId(data.botId) }
      case 'create': {
        assertAllowedKeys(data, CREATE_KEYS)
        const name = parseName(data.name)
        const handle = parseHandle(data.handle)
        const description =
          data.description === undefined ? undefined : parseDescription(data.description)
        const palette = data.palette === undefined ? 'fox' : parsePalette(data.palette)
        const preset = data.preset === undefined ? 'fox' : parsePreset(data.preset)
        if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
        const roleMarkdown =
          data.roleMarkdown === undefined ? '' : parseRoleMarkdown(data.roleMarkdown)
        // Safe default: read-only. Never default to or allow full access on create.
        const chatLevel: SafeBotGrantLevel =
          data.chatLevel === undefined ? 'read' : parseSafeGrantLevel(data.chatLevel)
        const projectGrants =
          data.projectGrants === undefined
            ? []
            : parseProjectGrants(data.projectGrants, (p) => this.ctx.project(p))
        return {
          action: 'create',
          name,
          handle,
          ...(description !== undefined ? { description } : {}),
          palette,
          preset,
          agentId: data.agentId,
          roleMarkdown,
          chatLevel,
          projectGrants,
        }
      }
      case 'update': {
        assertAllowedKeys(data, UPDATE_KEYS)
        const botId = safeId(data.botId)
        const parsed: Extract<ParsedRequest, { action: 'update' }> = { action: 'update', botId }
        let hasChange = false
        if (data.name !== undefined) {
          parsed.name = parseName(data.name)
          hasChange = true
        }
        if (data.handle !== undefined) {
          parsed.handle = parseHandle(data.handle)
          hasChange = true
        }
        if (data.description !== undefined) {
          parsed.description = parseDescription(data.description)
          hasChange = true
        }
        if (data.palette !== undefined) {
          parsed.palette = parsePalette(data.palette)
          hasChange = true
        }
        if (data.preset !== undefined) {
          parsed.preset = parsePreset(data.preset)
          hasChange = true
        }
        if (data.agentId !== undefined) {
          if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
          parsed.agentId = data.agentId
          hasChange = true
        }
        if (data.roleMarkdown !== undefined) {
          parsed.roleMarkdown = parseRoleMarkdown(data.roleMarkdown)
          // Require the roleHash observed at load time; never bypass conflict checks.
          if (
            typeof data.expectedRoleHash !== 'string' ||
            !ROLE_HASH_RE.test(data.expectedRoleHash)
          ) {
            throw new PreviewError('invalid_request')
          }
          parsed.expectedRoleHash = data.expectedRoleHash
          hasChange = true
        } else if (data.expectedRoleHash !== undefined) {
          throw new PreviewError('unexpected_field')
        }
        if (data.chatLevel !== undefined) {
          parsed.chatLevel = parseSafeGrantLevel(data.chatLevel)
          hasChange = true
        }
        if (data.grantChanges !== undefined) {
          parsed.grantChanges = parseGrantChanges(data.grantChanges, (p) => this.ctx.project(p))
          hasChange = true
        }
        if (!hasChange) throw new PreviewError('invalid_request')
        return parsed
      }
      case 'setPaused':
        assertAllowedKeys(data, PAUSE_KEYS)
        if (typeof data.paused !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'setPaused', botId: safeId(data.botId), paused: data.paused }
      case 'newChat':
        assertAllowedKeys(data, NEW_CHAT_KEYS)
        return { action: 'newChat', botId: safeId(data.botId) }
      case 'renameChat': {
        assertAllowedKeys(data, RENAME_CHAT_KEYS)
        if (typeof data.title !== 'string' || hasControlOrSurrogate(data.title)) {
          throw new PreviewError('invalid_request')
        }
        const title = data.title.trim().replace(/\s+/g, ' ')
        if (!title || title.length > BOT_CHAT_TITLE_CHARS) throw new PreviewError('invalid_request')
        return {
          action: 'renameChat',
          botId: safeId(data.botId),
          chatId: safeId(data.chatId),
          title,
        }
      }
      case 'archiveChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'archiveChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'restoreChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'restoreChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'setDefaultChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'setDefaultChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'sendChat': {
        assertAllowedKeys(data, SEND_CHAT_KEYS)
        const botId = safeId(data.botId)
        const chatId = data.chatId === undefined ? undefined : safeId(data.chatId)
        if (typeof data.text !== 'string') throw new PreviewError('missing_text')
        if (data.text.length > MAX_CHAT_TEXT_CHARS) throw new PreviewError('text_too_long')
        if (hasMultilineForbidden(data.text)) throw new PreviewError('invalid_request')
        const text = data.text.trim()
        if (!text) throw new PreviewError('empty_text')
        return { action: 'sendChat', botId, ...(chatId !== undefined ? { chatId } : {}), text }
      }
      case 'chatHistory':
        assertAllowedKeys(data, HISTORY_KEYS)
        return {
          action: 'chatHistory',
          botId: safeId(data.botId),
          sessionId: safeId(data.sessionId),
        }
      case 'cancelRequest':
        assertAllowedKeys(data, CANCEL_REQ_KEYS)
        return {
          action: 'cancelRequest',
          botId: safeId(data.botId),
          requestId: safeId(data.requestId),
        }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private async ensureBot(botId: string): Promise<BotView> {
    try {
      const bot = await this.ctx.port.request('bots.get', { botId })
      const projected = this.trackBot(bot)
      if (!projected) throw new PreviewError('not_found')
      return bot
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'not_found'))
    }
  }

  private async handleList(): Promise<{
    action: 'list'
    bots: WireBot[]
    requests: WireBotRequest[]
  }> {
    let result
    try {
      result = await this.ctx.port.request('bots.list', undefined)
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    this.bots.clear()
    this.botChannelKeys.clear()
    this.requests.clear()
    this.sessionToBot.clear()
    this.channelMeta = sanitizeChannelViews(result.channels, this.locale())

    const bots: WireBot[] = []
    for (const rawBot of (Array.isArray(result.bots) ? result.bots : []).slice(0, MAX_LIST_BOTS)) {
      const projected = this.trackBot(rawBot)
      if (projected) bots.push(projected)
    }
    const requests: WireBotRequest[] = []
    for (const rawReq of (Array.isArray(result.requests) ? result.requests : []).slice(
      0,
      MAX_LIST_REQUESTS,
    )) {
      if (!this.bots.has(rawReq.botId)) continue
      const projected = this.trackRequest(rawReq)
      if (projected) requests.push(projected)
    }
    return { action: 'list', bots, requests }
  }

  private async handleGet(botId: string): Promise<{ action: 'get'; bot: WireBot }> {
    const raw = await this.ensureBot(botId)
    const bot = this.trackBot(raw)
    if (!bot) throw new PreviewError('not_found')
    return { action: 'get', bot }
  }

  private async handleCreate(
    req: Extract<ParsedRequest, { action: 'create' }>,
  ): Promise<{ action: 'create'; bot: WireBot }> {
    const grants: BotGrant[] = req.projectGrants.map((grant) => ({
      kind: 'project',
      hostId: null,
      path: grant.path,
      name: folderBasename(grant.path),
      level: grant.level,
    }))
    const draft: BotDraft = {
      name: req.name,
      handle: req.handle,
      ...(req.description !== undefined ? { description: req.description } : {}),
      avatar: { kind: 'preset', preset: req.preset, palette: req.palette },
      agentId: req.agentId,
      grants,
      roleMarkdown: req.roleMarkdown,
      chatLevel: req.chatLevel,
    }
    let created: BotView
    try {
      created = await this.ctx.port.request('bots.create', draft)
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'create_failed'))
    }
    const bot = this.trackBot(created)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'create', bot }
  }

  private async handleUpdate(
    req: Extract<ParsedRequest, { action: 'update' }>,
  ): Promise<{ action: 'update'; bot: WireBot }> {
    const current = await this.ensureBot(req.botId)
    const changes: BotChanges = {}
    if (req.name !== undefined) changes.name = req.name
    if (req.handle !== undefined) changes.handle = req.handle
    if (req.description !== undefined) changes.description = req.description
    if (req.palette !== undefined || req.preset !== undefined) {
      const prevPalette: BotAvatarPalette =
        current.avatar.kind !== 'image' &&
        current.avatar.palette !== undefined &&
        PALETTE_SET.has(current.avatar.palette)
          ? current.avatar.palette
          : 'fox'
      const prevPreset: BotAvatarPreset =
        current.avatar.kind === 'preset' && PRESET_SET.has(current.avatar.preset)
          ? current.avatar.preset
          : 'fox'
      changes.avatar = {
        kind: 'preset',
        preset: req.preset ?? prevPreset,
        palette: req.palette ?? prevPalette,
      }
    }
    if (req.agentId !== undefined) changes.agentId = req.agentId
    if (req.roleMarkdown !== undefined) {
      changes.roleMarkdown = req.roleMarkdown
      changes.expectedRoleHash = req.expectedRoleHash!
    }
    if (req.chatLevel !== undefined) changes.chatLevel = req.chatLevel
    if (req.grantChanges !== undefined) {
      // Apply only explicit local-project deltas; preserve untouched local projects (including
      // full-access or unlisted projects) and all non-local/SSH/folder/MCP grants.
      const removeSet = new Set(req.grantChanges.remove)
      const setMap = new Map(req.grantChanges.set.map((g) => [g.path, g]))
      const nextGrants: BotGrant[] = []
      const applied = new Set<string>()
      for (const existing of Array.isArray(current.grants) ? current.grants : []) {
        if (existing.kind === 'project' && existing.hostId === null) {
          if (removeSet.has(existing.path)) continue
          const replacement = setMap.get(existing.path)
          if (replacement) {
            nextGrants.push({
              kind: 'project',
              hostId: null,
              path: replacement.path,
              name: folderBasename(replacement.path),
              level: replacement.level,
            })
            applied.add(replacement.path)
          } else {
            nextGrants.push(existing)
          }
        } else {
          nextGrants.push(existing)
        }
      }
      for (const grant of req.grantChanges.set) {
        if (!applied.has(grant.path)) {
          nextGrants.push({
            kind: 'project',
            hostId: null,
            path: grant.path,
            name: folderBasename(grant.path),
            level: grant.level,
          })
        }
      }
      changes.grants = nextGrants
    }

    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.update', { botId: req.botId, changes })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'update', bot }
  }

  private async handleSetPaused(
    botId: string,
    paused: boolean,
  ): Promise<{ action: 'setPaused'; bot: WireBot }> {
    await this.ensureBot(botId)
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.setPaused', { botId, paused })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'setPaused', bot }
  }

  private async handleNewChat(
    botId: string,
  ): Promise<{ action: 'newChat'; chatId: string; bot: WireBot }> {
    await this.ensureBot(botId)
    let res: { chatId: string; bot: BotView }
    try {
      res = await this.ctx.port.request('bots.newChat', { botId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(res.bot)
    if (!bot || typeof res.chatId !== 'string' || !res.chatId) {
      throw new PreviewError('request_failed')
    }
    return { action: 'newChat', chatId: res.chatId, bot }
  }

  private async ensurePersonalChat(botId: string, chatId: string): Promise<BotChat> {
    const current = await this.ensureBot(botId)
    const chat = botChats(current).find((c) => c.id === chatId)
    if (!chat) throw new PreviewError('not_found')
    if (chat.kind === 'channel') throw new PreviewError('operation_restricted')
    return chat
  }

  private async handleRenameChat(
    botId: string,
    chatId: string,
    title: string,
  ): Promise<{ action: 'renameChat'; botId: string; chatId: string; bot: WireBot }> {
    await this.ensurePersonalChat(botId, chatId)
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.renameChat', { botId, chatId, title })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'renameChat', botId: bot.id, chatId, bot }
  }

  private async handleArchiveChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'archiveChat'; botId: string; chatId: string; bot: WireBot }> {
    const chat = await this.ensurePersonalChat(botId, chatId)
    if (chat.archived) throw new PreviewError('conflict')
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.archiveChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'archiveChat', botId: bot.id, chatId, bot }
  }

  private async handleRestoreChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'restoreChat'; botId: string; chatId: string; bot: WireBot }> {
    const chat = await this.ensurePersonalChat(botId, chatId)
    if (!chat.archived) throw new PreviewError('conflict')
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.restoreChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'restoreChat', botId: bot.id, chatId, bot }
  }

  private async handleSetDefaultChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'setDefaultChat'; botId: string; chatId: string; bot: WireBot }> {
    const chat = await this.ensurePersonalChat(botId, chatId)
    if (chat.archived) throw new PreviewError('conflict')
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.setDefaultChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'setDefaultChat', botId: bot.id, chatId, bot }
  }

  private async handleSendChat(req: Extract<ParsedRequest, { action: 'sendChat' }>): Promise<{
    action: 'sendChat'
    botId: string
    chatId: string | null
    sessionId: string
    bot: WireBot
  }> {
    const current = await this.ensureBot(req.botId)
    if (current.paused) throw new PreviewError('operation_restricted')
    const allChats = botChats(current)
    let targetChat: BotChat | undefined
    if (req.chatId !== undefined) {
      targetChat = allChats.find((c) => c.id === req.chatId && !c.archived)
      if (!targetChat) throw new PreviewError('not_found')
      // Never send into external channel chats from this desktop service.
      if (targetChat.kind === 'channel') throw new PreviewError('operation_restricted')
    }
    let res: { sessionId: string; bot: BotView }
    try {
      if (!targetChat || targetChat.kind === 'main') {
        res = await this.ctx.port.request('bots.sendMain', { botId: req.botId, text: req.text })
      } else {
        res = await this.ctx.port.request('bots.sendChat', {
          botId: req.botId,
          chatId: targetChat.id,
          text: req.text,
        })
      }
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'prompt_failed'))
    }
    const bot = this.trackBot(res.bot)
    if (!bot || typeof res.sessionId !== 'string' || !res.sessionId) {
      throw new PreviewError('prompt_failed')
    }
    this.sessionToBot.set(res.sessionId, bot.id)
    const resolvedChatId =
      targetChat?.id ??
      bot.chats.find((c) => c.sessionId === res.sessionId)?.id ??
      bot.defaultChatId
    return {
      action: 'sendChat',
      botId: bot.id,
      chatId: resolvedChatId,
      sessionId: res.sessionId,
      bot,
    }
  }

  private async handleChatHistory(
    botId: string,
    sessionId: string,
  ): Promise<{
    action: 'chatHistory'
    botId: string
    sessionId: string
    readOnly: boolean
    status: SessionStatus
    entries: WireTranscriptEntry[]
  }> {
    const current = await this.ensureBot(botId)
    const matchedChat = botChats(current).find(
      (c) => c.kind !== 'channel' && c.sessionId === sessionId,
    )
    const ownsChat = current.mainSessionId === sessionId || matchedChat !== undefined
    const isArchivedChat = matchedChat?.archived === true
    let ownsWork = false
    if (!ownsChat) {
      const knownReq = [...this.requests.values()].find(
        (r) => r.botId === botId && r.sessionId === sessionId && !r.remoteHost,
      )
      if (knownReq) {
        ownsWork = true
      } else {
        // Refresh request ownership once if not yet cached.
        const listed = await this.handleList()
        ownsWork = listed.requests.some(
          (r) => r.botId === botId && r.sessionId === sessionId && !r.remoteHost,
        )
      }
    }
    if (!ownsChat && !ownsWork) throw new PreviewError('operation_restricted')

    let snap: SessionSnapshot
    try {
      snap = await this.ctx.port.request('sessions.snapshot', { sessionId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'snapshot_failed'))
    }
    const session = snap.session
    if (
      !session ||
      session.id !== sessionId ||
      session.bot?.botId !== botId ||
      (session.origin !== 'bot_main' && session.origin !== 'bot_work')
    ) {
      throw new PreviewError('operation_restricted')
    }
    this.sessionToBot.set(sessionId, botId)
    return {
      action: 'chatHistory',
      botId,
      sessionId,
      readOnly: session.origin === 'bot_work' || isArchivedChat,
      status: safeSessionStatus(session.status),
      entries: projectTranscriptEntries(Array.isArray(snap.entries) ? snap.entries : []),
    }
  }

  private async handleCancelRequest(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'cancelRequest'; request: WireBotRequest }> {
    let existing = this.requests.get(requestId)
    if (!existing) {
      await this.handleList()
      existing = this.requests.get(requestId)
    }
    if (!existing || existing.botId !== botId) {
      throw new PreviewError('not_found')
    }
    let cancelled: BotRequest
    try {
      cancelled = await this.ctx.port.request('bots.cancelRequest', { requestId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'cancel_failed'))
    }
    const projected = this.trackRequest(cancelled)
    if (!projected) throw new PreviewError('cancel_failed')
    return { action: 'cancelRequest', request: projected }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (isRecord(data) && data.action === 'cancelBotPairing') {
      if (!this.channels) throw new PreviewError('operation_restricted')
      return this.channels.cancelPairing(data)
    }
    if (isRecord(data) && data.action === 'channelSettings') {
      if (!this.channels) throw new PreviewError('operation_restricted')
      return this.channels.handle(data)
    }
    const req = this.parseRequest(data)
    switch (req.action) {
      case 'list':
        return this.handleList()
      case 'get':
        return this.handleGet(req.botId)
      case 'create':
        return this.handleCreate(req)
      case 'update':
        return this.handleUpdate(req)
      case 'setPaused':
        return this.handleSetPaused(req.botId, req.paused)
      case 'newChat':
        return this.handleNewChat(req.botId)
      case 'renameChat':
        return this.handleRenameChat(req.botId, req.chatId, req.title)
      case 'archiveChat':
        return this.handleArchiveChat(req.botId, req.chatId)
      case 'restoreChat':
        return this.handleRestoreChat(req.botId, req.chatId)
      case 'setDefaultChat':
        return this.handleSetDefaultChat(req.botId, req.chatId)
      case 'sendChat':
        return this.handleSendChat(req)
      case 'chatHistory':
        return this.handleChatHistory(req.botId, req.sessionId)
      case 'cancelRequest':
        return this.handleCancelRequest(req.botId, req.requestId)
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    switch (event.type) {
      case 'bot.changed': {
        const bot = this.trackBot(event.bot)
        if (bot) this.ctx.emit(0, { event: 'botChanged', bot })
        break
      }
      case 'bot.removed': {
        if (typeof event.botId === 'string' && event.botId && !hasControlOrSurrogate(event.botId)) {
          this.removeBot(event.botId)
          this.ctx.emit(0, { event: 'botRemoved', botId: event.botId })
        }
        break
      }
      case 'bot.request': {
        const request = this.trackRequest(event.request)
        if (request) this.ctx.emit(0, { event: 'requestChanged', request })
        break
      }
      case 'bot.requestsRemoved': {
        if (
          typeof event.botId === 'string' &&
          event.botId &&
          !hasControlOrSurrogate(event.botId) &&
          Array.isArray(event.requestIds)
        ) {
          const requestIds = event.requestIds.filter(
            (id): id is string => typeof id === 'string' && !!id && !hasControlOrSurrogate(id),
          )
          for (const id of requestIds) this.requests.delete(id)
          if (requestIds.length > 0) {
            this.ctx.emit(0, { event: 'requestsRemoved', botId: event.botId, requestIds })
          }
        }
        break
      }
      case 'session.summary': {
        const summary = event.summary
        const botId = summary.bot?.botId ?? this.sessionToBot.get(summary.id)
        if (botId && this.bots.has(botId) && !hasControlOrSurrogate(summary.id)) {
          this.sessionToBot.set(summary.id, botId)
          this.ctx.emit(0, {
            event: 'chatUpdated',
            botId,
            sessionId: summary.id,
            status: safeSessionStatus(summary.status),
          })
        }
        break
      }
      case 'bot.channelsChanged': {
        // Project only safe read-only connection states; strip all credentials, pairing codes,
        // owner IDs, allowed chat IDs, and raw error details before caching or emitting.
        this.channelMeta = sanitizeChannelViews(event.channels, this.locale())
        const byBot: Record<string, WireBotChannelStatus[]> = {}
        for (const [botId, bot] of this.bots) {
          const boundKeys = this.botChannelKeys.get(botId) ?? new Set<string>()
          const keys = new Set<string>(boundKeys)
          for (const [key, meta] of this.channelMeta) {
            if (meta.perBot.has(botId)) keys.add(key)
          }
          const statuses: WireBotChannelStatus[] = []
          for (const key of keys) {
            const meta = this.channelMeta.get(key)
            if (!meta) continue
            const bound = boundKeys.has(key)
            if (meta.mode === 'connections') {
              const conn = meta.perBot.get(botId)
              if (!conn && !bound) continue
              statuses.push({
                shortLabel: meta.shortLabel,
                title: meta.title,
                state: conn ? conn.state : 'off',
                enabled: conn ? conn.active : false,
                conflict: conn ? conn.conflict : false,
              })
            } else if (bound) {
              statuses.push({
                shortLabel: meta.shortLabel,
                title: meta.title,
                state: meta.sharedEnabled ? meta.sharedState : 'off',
                enabled: meta.sharedEnabled,
                conflict: false,
              })
            }
            if (statuses.length >= 16) break
          }
          bot.channels = statuses
          byBot[botId] = statuses
        }
        if (Object.keys(byBot).length > 0) {
          this.ctx.emit(0, { event: 'channelStates', byBot })
        }
        break
      }
      default:
        break
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.channels?.close()
    this.bots.clear()
    this.botChannelKeys.clear()
    this.channelMeta.clear()
    this.requests.clear()
    this.sessionToBot.clear()
  }
}
