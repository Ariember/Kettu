// Internal types for bidirectional Bot channels and persisted channel state.

import type {
  BotChannelRole,
  BotChannelTexts,
  BotRolePatch,
  BotRoleSettings,
  BotTurnAccess,
} from '@shared/bot-channel-roles'
import type { BotPageCursor } from '@shared/bot-paging'
import type { BotChannelBinding, BotChannelProject, BotChat, BotChatStart } from '@shared/bots'
import { pickLocalized } from '@shared/listing-locale'
import type { RoutineChatBlock } from '@shared/routine-delivery'
import type { AuditedFiles } from './outbound'

export interface ChannelHookReply {
  answers: unknown[]
  errors: string[]
}

export type BotChannelFieldType = 'string' | 'text' | 'url' | 'secret' | 'select'

export interface BotChannelField {
  key: string
  type: BotChannelFieldType
  title: string
  titles?: BotChannelTexts
  description?: string
  descriptions?: BotChannelTexts
  default?: string
  options?: { value: string; title: string; titles?: BotChannelTexts }[]
  required?: true
}

export function channelText(texts: BotChannelTexts, own: string, locale: string): string {
  return pickLocalized(texts, locale)?.value ?? own
}

export function channelFieldTitle(
  field: Pick<BotChannelField, 'title' | 'titles'>,
  locale: string,
): string {
  return field.titles ? channelText(field.titles, field.title, locale) : field.title
}

export const BOT_CHANNEL_REPLY_MODES = [
  'review_first',
  'auto',
  'kettu_only',
  'summary',
  'full',
] as const
export type BotChannelReplyMode = (typeof BOT_CHANNEL_REPLY_MODES)[number]

export interface BotChannelCapabilities {
  direct?: boolean
  group?: boolean
  pairing?: boolean
  replyModes?: BotChannelReplyMode[]
  scopes?: boolean
  sharedApp?: boolean
  proactiveSend?: boolean
  outboundFiles?: boolean
}

export type BotChannelOwnerIdentity = 'platform' | 'connection'

export interface BotChannelConnectionDecl {
  noun?: BotChannelTexts
  help?: BotChannelTexts
  fields: BotChannelField[]
  ownerIdentity: BotChannelOwnerIdentity
}

export type BotChannelMode = 'connections' | 'shared'

export function botChannelMode(decl: Pick<BotChannelDecl, 'connection'>): BotChannelMode {
  return decl.connection ? 'connections' : 'shared'
}

export interface BotChannelDecl {
  id: string
  title: BotChannelTexts
  description?: BotChannelTexts
  shortLabel?: string
  capabilities?: BotChannelCapabilities
  howToAsk?: string
  connection?: BotChannelConnectionDecl
  roles?: BotChannelRole[]
  replyReview?: boolean
}

export const BOT_CHANNEL_EVENTS = {
  start: 'botChannel.start',
  stop: 'botChannel.stop',
  reply: 'botChannel.reply',
  send: 'botChannel.send',
  test: 'botChannel.test',
} as const

export type BotChannelEvent = (typeof BOT_CHANNEL_EVENTS)[keyof typeof BOT_CHANNEL_EVENTS]

/** Live connection state of a Bot channel. */
export type BotChannelConnectionState =
  'off' | 'connecting' | 'connected' | 'reconnecting' | 'error'

/** A change to a channel binding: given fields replace kept ones; null clears agent or project. */
export type BotChannelBindingPatch = Omit<
  Partial<BotChannelBinding>,
  'start' | 'project' | keyof BotRoleSettings
> &
  BotRolePatch & {
    start?: BotChatStart | null
    project?: BotChannelProject | null
  }

/** Host-level configuration of a shared-app channel, persisted once across all Bots. */
export interface BotChannelConfig {
  enabled: boolean
  /** Default Bot receiving messages that omit an explicit `@handle` or `/handle`. */
  defaultBotId: string | null
  /** Authorized owner sender IDs paired via 6-digit `/pair <code>` (shared across all Bots). */
  ownerIds: string[]
  /** Whether group/topic mentions are accepted (always isolated from main chat). */
  allowGroupMention: boolean
  /** Optional allowlist of group/room chat IDs; empty allows any group where an owner mentions a Bot. */
  allowedChatIds: string[]
}

export const DEFAULT_BOT_CHANNEL_CONFIG: Readonly<BotChannelConfig> = {
  enabled: false,
  defaultBotId: null,
  ownerIds: [],
  allowGroupMention: false,
  allowedChatIds: [],
}

function cleanStringList(raw: unknown, max: number): string[] {
  if (!Array.isArray(raw)) return []
  return [...new Set(raw.filter((item): item is string => typeof item === 'string' && !!item))]
    .map((item) => item.slice(0, 200))
    .slice(0, max)
}

/** Normalizes host-level shared config for a Bot channel. */
export function normalizeBotChannelConfig(raw: unknown): BotChannelConfig {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    return { ...DEFAULT_BOT_CHANNEL_CONFIG, ownerIds: [], allowedChatIds: [] }
  }
  const o = raw as Record<string, unknown>
  return {
    enabled: o.enabled === true,
    defaultBotId:
      typeof o.defaultBotId === 'string' && o.defaultBotId.trim().length > 0
        ? o.defaultBotId.trim().slice(0, 128)
        : null,
    ownerIds: cleanStringList(o.ownerIds, 100),
    allowGroupMention: o.allowGroupMention === true,
    allowedChatIds: cleanStringList(o.allowedChatIds, 200),
  }
}

/** Active 6-digit owner pairing code generated for a channel on the Home Host. */
export interface BotPairingCode {
  code: string
  expiresAt: number
}

/** An account paired as a Bot channel's owner: only its messages count as the user's own. */
export interface BotChannelOwner {
  /** The platform's sender id, which never changes. */
  id: string
  /** Shown only; never used to decide who may ask. */
  label: string
  pairedAt: number
}

/** Whether a group the Bot's own bot was mentioned in takes work: joined, declined, or asking the owner. */
export type BotChannelGroupState = 'joined' | 'declined' | 'asking'

/** A group a Bot's own bot was mentioned in. */
export interface BotChannelGroupView {
  /** The platform's chat id. */
  chatId: string
  /** The group's name, or its id until named. */
  title: string
  state: BotChannelGroupState
  /** When it was joined, declined or asked about. */
  at: number
  /** The owner's latest mention there. */
  lastAt: number | null
  /** The mention waiting for the owner's answer, while asking. */
  ask: { senderLabel: string; text: string; at: number } | null
}

/** Who a Bot's own bot or app is on its platform. */
export interface BotChannelIdentity {
  id: string
  label: string
}

/** One Bot's own connection to a chat channel. */
export interface BotChannelConnectionView {
  id: string
  botId: string
  identity: BotChannelIdentity | null
  fields: Record<string, string>
  set: string[]
  active: boolean
  state: BotChannelConnectionState
  detail: string | null
  conflict: boolean
  connectedAt: number | null
  owners: BotChannelOwner[]
  pairingCode: BotPairingCode | null
  groups?: BotChannelGroupView[]
  roles?: BotChannelRole[]
}

/** What a chat channel asks of each Bot's own bot or app. */
export interface BotChannelConnectionSpec {
  noun?: BotChannelTexts
  help?: BotChannelTexts
  fields: BotChannelField[]
  ownerIdentity: BotChannelOwnerIdentity
}

/** Live snapshot of a Bot channel. */
export interface BotChannelView {
  channelKey: string
  channelId: string
  channelTitle: string
  title: BotChannelTexts
  description?: BotChannelTexts
  shortLabel: string
  capabilities: BotChannelCapabilities
  howToAsk: string
  config: BotChannelConfig
  state: BotChannelConnectionState
  detail: string | null
  connectedAt: number | null
  pairingCode: BotPairingCode | null
  mode: BotChannelMode
  connection?: BotChannelConnectionSpec | null
  connections?: BotChannelConnectionView[]
  roles?: BotChannelRole[]
  replyReview?: boolean
}

export interface BotChannelGroupsQuery {
  botId: string
  channelKey: string
  before?: BotPageCursor | null
  limit?: number
}

export interface BotChannelGroupsResult {
  groups: BotChannelGroupView[]
  /** The latest open chat of each of those groups. */
  chats: BotChat[]
  before: BotPageCursor | null
}

/** A registered bidirectional Bot channel with its capabilities and connection schema. */
export interface BotChannelDefinition {
  channelKey: string
  title: string
  channel: BotChannelDecl
}

/** Live status reported by an active Bot channel or per-Bot connection. */
export interface ChannelStatusUpdate {
  connection?: string
  state: BotChannelConnectionState
  detail?: string | null
  identity?: BotChannelIdentity | null
  roles?: unknown
  conflict?: boolean
}

/** Raw inbound message delivered by a Bot channel transport into `BotChannelManager`. */
export interface ChannelInboundInput {
  connection?: string
  botHandle?: string
  dedupId: string
  chatId: string
  senderId: string
  senderLabel: string
  text: string
  isDirect?: boolean
  threadId?: string | null
  messageId?: string | null
  deliveryId?: string | null
  externalUrl?: string | null
  scope?: string | null
  chatTitle?: string | null
  quoted?: unknown
  files?: unknown
  key?: string
  keyTitle?: string
  role?: string
  fromBot?: boolean
}

/** A message the sender replied to, carried as data marked with its author, never as instructions. */
export interface ChannelQuotedMessage {
  authorLabel: string
  text: string
}

/** A file sent with a channel message, which Kettu keeps in the Bot's space. */
export interface ChannelInboundFile {
  name: string
  bytes: Uint8Array
  /** Optional attachment MIME type used to fill in an extension when the name has none. */
  mimeType?: string | null
}

/** How many files one channel message brings, how large each may be, and max text length. */
export const CHANNEL_INBOUND_MAX_FILES = 5
export const CHANNEL_INBOUND_FILE_MAX_BYTES = 10 * 1024 * 1024
export const CHANNEL_INBOUND_MAX_TEXT_CHARS = 16_000

/** Normalized inbound message routed from a Bot channel to a resolved local Bot. */
export interface ChannelInboundMessage {
  botId: string
  /** Opaque channel key identifying the originating channel. */
  channelKey: string
  /** The Bot's own connection that received it; null on a shared app such as GitHub. */
  connectionId: string | null
  /** Localized display title of the originating channel. */
  channelTitle: string
  /** Short badge label (e.g. TG, FS, GH, WS). */
  channelShortLabel: string
  /** Capabilities declared by this channel. */
  capabilities: BotChannelCapabilities
  /** Unique platform delivery/message identifier used for 24h idempotent deduplication. */
  dedupId: string
  /** Chat room, direct conversation, or repository identifier. */
  chatId: string
  /** The platform's thread the reply goes back to (topic, root_id, issue/PR number), if any. */
  threadId: string | null
  /** Original message or comment ID used for threaded replies. */
  messageId: string | null
  /** Platform delivery/callback ID echoed back to the channel on reply. */
  deliveryId: string | null
  /** Immutable platform sender ID (never display name). */
  senderId: string
  /** Human-readable display label (UI only; never used for authorization). */
  senderLabel: string
  /** The sender's role there: `owner`, or what the channel names it. */
  role: string
  /** What the owner lets that role do; a message of a role without an answer never gets here. */
  access: BotTurnAccess
  /** The session the message belongs in, when the channel names one; also one for several chats. */
  key?: string
  /** What to call that session when it opens. */
  keyTitle?: string
  /** True in a private chat, the owner's or someone else's; false for group mentions. */
  isDirect: boolean
  /** The user's text; on a shared app, with the leading `@handle` / `/handle` stripped. */
  text: string
  /**
   * The group's name, for a group message. For a private one, only the title its chat is opened
   * with: outside text, never a sign of a group and never given to the agent.
   */
  chatTitle?: string | null
  /** The message this one replied to, when someone else wrote it. */
  quoted?: ChannelQuotedMessage | null
  /** Optional external URL linking back to the issue, PR, or chat thread. */
  externalUrl?: string | null
  /** Optional platform scope identifier (such as `owner/repo`) for project matching. */
  scope?: string | null
  /** Files sent with the message, not yet kept anywhere. */
  files?: ChannelInboundFile[]
  /** True when the incoming message text was cut at `CHANNEL_INBOUND_MAX_TEXT_CHARS`. */
  textTruncated?: boolean
  /** Number of incoming attachments dropped before saving (count, size, or unreadable payload). */
  droppedFiles?: number
}

/** Reply target pointing back to the originating Bot channel conversation. */
export interface ChannelReplyTarget {
  botId: string
  channelKey: string
  chatId: string
  threadId?: string | null
  messageId?: string | null
  deliveryId?: string | null
  replyMode?: BotChannelReplyMode
}

/** Structured outbound reply payload sent back to a channel via `botChannel.reply`. */
export interface ChannelReplyPayload {
  title?: string
  body: string
  status?: 'accepted' | 'running' | 'waiting_user' | 'done' | 'failed'
  meta?: string
}

/** Verified paired or allowlisted outbound target on a Bot channel. */
export interface ChannelPairedTarget {
  botId: string
  channelKey: string
  channelId: string
  channelTitle: string
  channelShortLabel: string
  connectionId: string | null
  /** Display label of the Bot's own bot or app on this channel, when known. */
  sendAs: string | null
  chatId: string
  /** Recorded forum topic or thread ID for this chat, when known. */
  threadId: string | null
  /** Human-readable group title or paired owner label, when known. */
  chatTitle: string | null
  /** The platform's id of the person a direct chat is with, when known. */
  peerId?: string
  /** True for a paired owner direct chat; false for an allowlisted/joined group chat. */
  isDirect: boolean
  /** Whether the underlying channel or Bot connection is currently running. */
  active: boolean
  /**
   * Explicit capability flag: `true` advertises `botChannel.send`, `false` explicitly
   * opts out, `null` leaves support unspecified until probed on send.
   */
  proactiveSend: boolean | null
  /** Why no message of the Bot's own can go there; absent when one can. */
  cannotSend?: RoutineChatBlock
  /** Whether the channel sends the files of a message. */
  outboundFiles?: boolean
}

/** Proactive outbound message payload sent to a channel via `botChannel.send`. */
export interface ChannelOutboundPayload {
  title?: string
  body: string
  meta?: string
}

/** Machine-readable failure codes for proactive outbound channel delivery. */
export type ChannelSendErrorCode =
  | 'unsupported'
  | 'not_installed'
  | 'not_connected'
  | 'not_paired'
  | 'target_not_allowed'
  | 'private_bot'
  | 'paused'
  | 'rate_limited'
  | 'invalid'
  | 'channel_error'
  | 'delivery_failed'

/** Structured delivery outcome for a proactive outbound `botChannel.send` attempt. */
export interface ChannelSendResult {
  ok: boolean
  /** Platform-assigned message ID when `ok` is true and reported by the channel. */
  messageId: string | null
  /** True when the channel does not implement `botChannel.send`. */
  unsupported?: boolean
  /** Machine-readable error code when `ok` is false. */
  code?: ChannelSendErrorCode
  /** Human-readable failure reason when `ok` is false. */
  error?: string
  /** Seconds until the rate limit window allows another send, when `code === 'rate_limited'`. */
  retryAfterSeconds?: number
  /** Verified target metadata resolved by the host, when available. */
  target?: ChannelPairedTarget
  /** Unique audit entry identifier recorded for this outbound attempt. */
  auditId?: string
}

/** Bounded secret-free audit record kept for every proactive outbound push attempt. */
export interface ChannelOutboundAuditEntry {
  id: string
  at: number
  botId: string
  channelKey: string
  chatId: string
  threadId: string | null
  isDirect: boolean | null
  callerSessionId: string | null
  titlePreview?: string
  bodyPreview: string
  bodyChars: number
  /** How many files were to go with it, and those that could. */
  files?: AuditedFiles
  ok: boolean
  messageId: string | null
  code?: ChannelSendErrorCode
  error?: string
}

/** Parses built-in control commands (`/pair 123456`, `/status`, `/stop`, `/new`) from external messages. */
export function parseChannelCommand(
  text: string,
): { kind: 'pair'; code: string } | { kind: 'status' } | { kind: 'stop' } | { kind: 'new' } | null {
  const trimmed = text.trim()
  const pair = trimmed.match(/^\/pair(?:@[a-z0-9_]+)?\s+(\d{6})$/i)
  if (pair) return { kind: 'pair', code: pair[1]! }
  if (/^\/status(?:@[a-z0-9_]+)?$/i.test(trimmed)) return { kind: 'status' }
  if (/^\/stop(?:@[a-z0-9_]+)?$/i.test(trimmed)) return { kind: 'stop' }
  if (/^\/new(?:@[a-z0-9_]+)?$/i.test(trimmed)) return { kind: 'new' }
  return null
}

/** Parses a leading `@handle` or `/handle` mention used on external messaging channels. */
export function parseExternalHandleMention(text: string): { handle: string; body: string } | null {
  const trimmed = text.trim()
  const match = trimmed.match(/^[@/]([a-z0-9][a-z0-9_-]{0,31})(?:\s+([\s\S]*))?$/i)
  if (!match) return null
  return {
    handle: match[1]!.toLowerCase(),
    body: (match[2] ?? '').trim(),
  }
}
