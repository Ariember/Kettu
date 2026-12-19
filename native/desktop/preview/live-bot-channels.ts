// The local main window may manage installed Bot channels. Keys, connection IDs,
// owners' account IDs, group IDs, URLs, test errors and pairing codes stay on the host.
import {
  botChannelConnection,
  channelModeOf,
  isBotPrivate,
  type BotView,
  type BotChannelView,
} from '@shared/bots'
import {
  parseBotChannelKey,
  isBotChannelReplySend,
  isBotChannelReplyLength,
  PLUGIN_BOT_CHANNEL_LIMITS,
} from '@shared/plugin-bot-channels'
import type { PluginTexts } from '@shared/plugins'
import type { ServiceContext } from './live-services'
import { liveIdentityCipher } from './live-identity-cipher'
import { copyRecoveryCodeToClipboard } from './live-account-sync'
import { PreviewError } from './protocol'

type Operation =
  | 'list'
  | 'connect'
  | 'disconnect'
  | 'test'
  | 'pair'
  | 'binding'
  | 'shared'
  | 'replyMode'
  | 'replyLength'
  | 'removeOwner'
  | 'acceptGroup'
  | 'rejectGroup'
  | 'removeGroup'
const operations = new Set<Operation>([
  'list',
  'connect',
  'disconnect',
  'test',
  'pair',
  'binding',
  'shared',
  'replyMode',
  'replyLength',
  'removeOwner',
  'acceptGroup',
  'rejectGroup',
  'removeGroup',
])
const STATES = ['connected', 'connecting', 'reconnecting', 'error', 'off']
const MAX_AGE_MS = 5 * 60_000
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

function safeLabel(value: unknown, fallback: string) {
  return typeof value === 'string' &&
    value.trim() &&
    value.length <= 80 &&
    !/[\p{Cc}\p{Cf}]|:\/\/|[a-z0-9_-]{32,}/iu.test(value)
    ? value.trim()
    : fallback
}

function at(index: unknown, length: number) {
  check(typeof index === 'number' && Number.isSafeInteger(index) && index >= 0 && index < length)
  return index
}

function project(bot: BotView, channel: BotChannelView, locale: string) {
  const key = parseBotChannelKey(channel.channelKey)
  check(key && key.pluginId === channel.pluginId && key.channelId === channel.channelId)
  const personal = channelModeOf(channel) === 'connections'
  const connection = personal ? botChannelConnection(channel, bot.id) : null
  const declared = personal ? (channel.connection?.fields ?? []) : []
  check(
    !personal ||
      (declared.length > 0 && declared.length <= PLUGIN_BOT_CHANNEL_LIMITS.connectionFields),
  )
  const translate = (texts: PluginTexts | undefined, title: string) =>
    safeLabel(texts?.[locale] ?? texts?.en ?? title, '—')
  const fields = declared.map((field) => {
    check(
      field.key &&
        !['__proto__', 'prototype', 'constructor'].includes(field.key) &&
        ['string', 'url', 'select', 'secret'].includes(field.type),
    )
    return {
      title: translate(field.titles, field.title),
      secret: field.type === 'secret',
      required: field.required === true,
      kept: connection?.set.includes(field.key) === true,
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
  const owners = connection?.owners ?? []
  const groups = restricted ? [] : (connection?.groups ?? [])
  const state = personal ? (connection?.state ?? 'off') : channel.state
  const locked = restricted && (!personal || !channel.capabilities.direct)
  const entry = {
    title: translate(channel.title, channel.pluginTitle),
    personal,
    enabled,
    locked,
    sharedEnabled: !personal && channel.config.enabled === true,
    missing: channel.missingRequiredSettings.length > 0,
    state: STATES.includes(state) ? state : 'error',
    connected: !!connection,
    conflict: connection?.conflict === true,
    group: !restricted && channel.capabilities.group === true,
    canPair:
      !locked &&
      channel.capabilities.pairing !== false &&
      (personal ? !!connection : channel.config.enabled === true),
    platformPairing: channel.connection?.ownerIdentity === 'platform',
    replyMode: isBotChannelReplySend(binding?.replyMode) ? binding.replyMode : 'review_first',
    replyLength: isBotChannelReplyLength(binding?.replyLength) ? binding.replyLength : 'summary',
    fields,
    owners: owners.map((owner, i) => ({
      name: owner.label !== owner.id ? safeLabel(owner.label, '#' + (i + 1)) : '#' + (i + 1),
    })),
    groups: groups.map((group, i) => ({
      name: group.title !== group.chatId ? safeLabel(group.title, '#' + (i + 1)) : '#' + (i + 1),
      status:
        group.state === 'joined' ? 'joined' : group.state === 'asking' ? 'asking' : 'declined',
    })),
  }
  const signature = JSON.stringify([
    channel.channelKey,
    channel.pluginId,
    channel.title,
    personal,
    restricted,
    binding,
    channel.config,
    channel.capabilities,
    declared,
    connection?.id,
    connection?.identity?.id,
    connection?.connectedAt,
    connection?.set,
    owners.map((o) => o.id),
    groups.map((g) => [g.chatId, g.state, g.at]),
  ])
  return { entry, signature, channel, connection }
}

type Row = ReturnType<typeof project>

function credentials(row: Row, input: unknown) {
  const declared = row.channel.connection?.fields ?? []
  check(Array.isArray(input) && input.length === declared.length)
  const values: Record<string, string> = Object.create(null)
  for (const [i, field] of declared.entries()) {
    const value = input[i]
    if (value === null || value === '') {
      check(
        !field.required ||
          row.entry.fields[i].kept ||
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
      values[field.key] = value.trim()
    }
  }
  check(Object.keys(values).length)
  return values
}

export class BotChannelSettings {
  private readonly abort = new AbortController()
  private review?: { botId: string; revision: number; signatures: string[]; expires: number }
  private revision = 0
  private pairing?: { botId: string; revision: number; stop: AbortController }
  constructor(
    private readonly ctx: ServiceContext,
    private readonly known: (botId: string) => boolean,
    private readonly options: Options = {},
  ) {}

  private now() {
    return this.options.now?.() ?? Date.now()
  }

  close() {
    this.review = undefined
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

  private async load(botId: string) {
    this.assertCurrent(botId)
    const [bot, channels] = await Promise.all([
      this.ctx.port.request('bots.get', { botId }),
      this.ctx.port.request('bots.channelsList', undefined),
    ])
    this.assertCurrent(botId)
    check(bot.id === botId && Array.isArray(channels) && channels.length <= 128)
    const locale = this.ctx.locale()
    return channels.map((channel) => project(bot, channel, locale))
  }

  private validateRequest(data: Record<string, unknown>) {
    const op = data.operation as Operation
    check(operations.has(op))
    const keys = [
      'action',
      'operation',
      'botId',
      ...(op === 'list' ? [] : ['revision', 'index', 'confirmed']),
      ...(op === 'connect' ? ['fields'] : []),
      ...(['binding', 'shared', 'replyMode', 'replyLength'].includes(op) ? ['value'] : []),
      ...(['removeOwner', 'acceptGroup', 'rejectGroup', 'removeGroup'].includes(op)
        ? ['item']
        : []),
    ]
    if (Object.keys(data).some((k) => !keys.includes(k))) throw new PreviewError('unexpected_field')
    check(typeof data.botId === 'string' && data.botId.length > 0)
    return { op, botId: data.botId }
  }

  async handle(data: Record<string, unknown>) {
    try {
      const { op, botId } = this.validateRequest(data)
      this.assertCurrent(botId)
      const protectedStore = await (this.options.protected?.() ??
        (!liveIdentityCipher.plainText() && liveIdentityCipher.available()))
      let rows = await this.load(botId)
      if (op !== 'list') {
        const prior = this.review
        allowed(
          prior &&
            data.confirmed === true &&
            data.revision === prior.revision &&
            prior.expires > this.now() &&
            prior.botId === botId,
        )
        const index = at(data.index, rows.length)
        const row = rows[index]
        if (row.signature !== prior.signatures[index]) throw new PreviewError('conflict')
        this.review = undefined
        await this.change(botId, row, op, data, protectedStore)
        rows = await this.load(botId)
      }
      this.assertCurrent(botId)
      const revision = ++this.revision
      this.review = {
        botId,
        revision,
        signatures: rows.map((row) => row.signature),
        expires: this.now() + MAX_AGE_MS,
      }
      return { botId, revision, protectedStore, channels: rows.map((row) => row.entry) }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  private async change(
    botId: string,
    row: Row,
    op: Exclude<Operation, 'list'>,
    data: Record<string, unknown>,
    protectedStore: boolean,
  ) {
    const { entry, channel, connection } = row
    const channelKey = channel.channelKey
    const target = { botId, channelKey }
    const route = entry.personal ? target : { channelKey }
    const port = this.ctx.port
    allowed(
      !entry.locked ||
        op === 'disconnect' ||
        op === 'removeOwner' ||
        (op === 'binding' && data.value === false),
    )
    switch (op) {
      case 'connect':
        allowed(protectedStore && entry.personal)
        await port.request('bots.channelConnect', {
          ...target,
          credentials: credentials(row, data.fields),
        })
        break
      case 'disconnect':
        allowed(entry.personal && connection)
        await port.request('bots.channelDisconnect', target)
        break
      case 'test': {
        allowed(entry.personal ? !!connection : !entry.missing)
        const result = await port.request('bots.channelTest', route)
        if (!result.ok || result.conflict)
          throw new PreviewError(result.conflict ? 'conflict' : 'request_failed')
        break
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
        break
      }
      case 'binding':
        check(typeof data.value === 'boolean')
        allowed(!entry.personal || connection || !data.value)
        await port.request('bots.channelBind', { ...target, binding: { enabled: data.value } })
        break
      case 'shared':
        check(typeof data.value === 'boolean')
        allowed(!entry.personal && (!data.value || !entry.missing))
        await port.request('bots.channelConfigure', { channelKey, config: { enabled: data.value } })
        break
      case 'replyMode':
        check(isBotChannelReplySend(data.value))
        allowed(entry.group)
        await port.request('bots.channelBind', { ...target, binding: { replyMode: data.value } })
        break
      case 'replyLength':
        check(isBotChannelReplyLength(data.value))
        allowed(entry.group)
        await port.request('bots.channelBind', { ...target, binding: { replyLength: data.value } })
        break
      case 'removeOwner': {
        allowed(connection)
        const ownerId = connection.owners[at(data.item, connection.owners.length)].id
        await port.request('bots.channelOwnerUnbind', { ...target, ownerId })
        break
      }
      case 'acceptGroup':
      case 'rejectGroup':
      case 'removeGroup': {
        allowed(entry.group && connection?.groups)
        const group = connection.groups[at(data.item, connection.groups.length)]
        const chatId = group.chatId
        if (op === 'removeGroup')
          await port.request('bots.channelGroupRemove', { ...target, chatId })
        else {
          allowed(group.state === 'asking')
          await port.request('bots.channelGroupAnswer', {
            ...target,
            chatId,
            join: op === 'acceptGroup',
          })
        }
        break
      }
    }
  }
}
