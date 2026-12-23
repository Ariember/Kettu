// Bot webhook management for the local main window. Webhook IDs, full URLs,
// one-time secrets, pagination cursors and query strings stay on the host;
// clipboard writes happen on the host through copyRecoveryCodeToClipboard.
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { BOT_VIEW_WEBHOOK_CALLS, type BotPageCursor } from '@shared/bot-paging'
import { BOT_WEBHOOK_CAUSES, type BotWebhookCause } from '@shared/bot-webhook-answers'
import {
  BOT_WEBHOOK_AUTH_HEADER_CHARS,
  BOT_WEBHOOK_CALLS_PER_MINUTE_MAX,
  BOT_WEBHOOK_INSTRUCTION_CHARS,
  BOT_WEBHOOK_NAME_CHARS,
  BOT_WEBHOOK_URL_CHARS,
  botGrantHold,
  botWebhookCeiling,
  cleanBotWebhookAuthHeader,
  cleanBotWebhookUrl,
  isBotGrantLevel,
  isBotWebhookAuthMode,
  normalizeBotWebhookDeliveries,
  type BotChannelProject,
  type BotChatStart,
  type BotGrantLevel,
  type BotRequest,
  type BotView,
  type BotWebhook,
  type BotWebhookAuthMode,
  type BotWebhookDelivery,
  type BotWebhookInput,
} from '@shared/bots'
import type { ServiceContext } from './live-services'
import { copyRecoveryCodeToClipboard } from './live-account-sync'
import { PreviewError } from './protocol'

export type WebhookOperation =
  | 'webhookCreate'
  | 'webhookUpdate'
  | 'webhookRotate'
  | 'webhookRemove'
  | 'webhookCopy'
  | 'webhookDismissSecret'
  | 'webhookCalls'
  | 'webhookConfirmGrant'
  | 'webhookOpenSession'

export type WebhookCopyKind = 'url' | 'tokenUrl' | 'secret' | 'example'

export const WEBHOOK_OPERATIONS = new Set<WebhookOperation>([
  'webhookCreate',
  'webhookUpdate',
  'webhookRotate',
  'webhookRemove',
  'webhookCopy',
  'webhookDismissSecret',
  'webhookCalls',
  'webhookConfirmGrant',
  'webhookOpenSession',
])

const COPY_KINDS = new Set<WebhookCopyKind>(['url', 'tokenUrl', 'secret', 'example'])
const CREATE_KEYS = new Set([
  'name',
  'instruction',
  'projectIndex',
  'authMode',
  'authHeader',
  'maxLevel',
  'callbackUrl',
  'startAgentId',
  'callsPerMinute',
])
const UPDATE_KEYS = new Set([
  'name',
  'instruction',
  'enabled',
  'maxLevel',
  'authMode',
  'authHeader',
  'callbackUrl',
  'projectIndex',
  'startAgentId',
  'callsPerMinute',
  'sessionIdleMinutes',
])
const ONE_TIME_SECRET_TTL_MS = 10 * 60_000
const MAX_WEBHOOKS = 100
const MAX_CALLS_PAGE = 50
const MAX_KEPT_LOADED_CALLS = 200
const KNOWN_CAUSES = new Set<string>(BOT_WEBHOOK_CAUSES)

export interface WireWebhookDelivery {
  at: number
  status: BotWebhookDelivery['status']
  cause: BotWebhookCause | null
  outcome: 'opened' | 'joined' | 'repeat' | null
  result: 'done' | 'failed' | 'stopped' | null
  callback: 'sent' | 'failed' | null
  canOpenSession: boolean
  workMark: string | null
}

export interface WireWebhookOpenTarget {
  kind: 'session'
  botId: string
  sessionId: string
}

export interface WireWebhookBurst {
  at: number
  calls: number
}

export interface WireWebhookEntry {
  name: string
  instruction: string
  enabled: boolean
  maxLevel: BotGrantLevel
  grantHeld: boolean
  authMode: BotWebhookAuthMode
  authHeader: string | null
  hasCallback: boolean
  callbackDisplay: string | null
  projectIndex: number | null
  startAgentId: AgentId | null
  callsPerMinute: number | null
  sessionIdleMinutes: number | null
  burst: WireWebhookBurst | null
  createdAt: number
  secretAt: number
  deliveries: WireWebhookDelivery[]
  hasMoreCalls: boolean
}

export interface WireMadeSecret {
  webhookIndex: number
  authMode: BotWebhookAuthMode
  authHeader: string | null
  hasTokenUrl: boolean
  hasAddress: boolean
}

export interface WireWebhooksSnapshot {
  available: boolean
  addressMask: string | null
  source: 'official' | 'own-relay' | null
  unavailable: 'own_relay_upgrade_required' | null
  tunable: boolean
  maxCount: number
  entries: WireWebhookEntry[]
  madeSecret: WireMadeSecret | null
}

export interface ProjectedWebhookRow {
  hook: BotWebhook
  entry: WireWebhookEntry
  deliveries: BotWebhookDelivery[]
  signature: string
}

export interface ProjectedWebhooks {
  snapshot: WireWebhooksSnapshot
  rows: ProjectedWebhookRow[]
  baseUrl: string | null
}

interface EphemeralSecret {
  botId: string
  webhookId: string
  url: string
  secret: string
  authMode: BotWebhookAuthMode
  authHeader: string | null
  expires: number
}

interface LoadedCallsPage {
  calls: BotWebhookDelivery[]
  before: BotPageCursor | null
  exhausted: boolean
}

interface CachedWebhookRequest {
  id: string
  sessionId: string | null
  remoteHost: boolean
  title: string
  webhookKey: string | null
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

function assertKeys(raw: Record<string, unknown>, valid: ReadonlySet<string>) {
  for (const key of Object.keys(raw)) {
    if (!valid.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasForbiddenControl(value: string, multiline: boolean): boolean {
  if (!multiline) return /[\p{Cc}\ud800-\udfff]/u.test(value)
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
    if (
      (code >= 0xdc00 && code <= 0xdfff) ||
      code <= 0x08 ||
      code === 0x0b ||
      code === 0x0c ||
      (code >= 0x0e && code <= 0x1f) ||
      (code >= 0x7f && code <= 0x9f)
    ) {
      return true
    }
  }
  return false
}

function projectKey(project: BotChannelProject): string {
  return `${project.hostId ?? ''}\n${project.path}`
}

function maskBaseUrl(baseUrl: string | null | undefined): string | null {
  if (typeof baseUrl !== 'string' || !baseUrl.trim()) return null
  const parsed = URL.parse(baseUrl.trim())
  if (!parsed || (parsed.protocol !== 'https:' && parsed.protocol !== 'http:')) return null
  return `${parsed.origin}/…`
}

function sanitizeCallbackDisplay(callbackUrl: string | null | undefined): string | null {
  if (typeof callbackUrl !== 'string' || !callbackUrl.trim()) return null
  const parsed = URL.parse(callbackUrl.trim())
  if (!parsed || (parsed.protocol !== 'https:' && parsed.protocol !== 'http:')) return null
  const path = parsed.pathname && parsed.pathname !== '/' ? parsed.pathname : ''
  const suffix = parsed.search || parsed.hash ? '?…' : ''
  const text = `${parsed.origin}${path}${suffix}`
  return text.length > 160 ? `${text.slice(0, 157)}…` : text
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
  if (!hasForbiddenControl(normalized, true)) return normalized.trim().slice(0, maxLen)
  let out = ''
  for (let i = 0; i < normalized.length; i++) {
    const code = normalized.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < normalized.length ? normalized.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += normalized.slice(i, i + 2)
        i++
      }
      continue
    }
    if (
      (code >= 0xdc00 && code <= 0xdfff) ||
      code <= 0x08 ||
      code === 0x0b ||
      code === 0x0c ||
      (code >= 0x0e && code <= 0x1f) ||
      (code >= 0x7f && code <= 0x9f)
    ) {
      continue
    }
    out += normalized[i]!
  }
  return out.trim().slice(0, maxLen)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optPositiveInt(value: unknown, max: number): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= max
    ? value
    : null
}

function safeWorkMark(hookName: string, req: CachedWebhookRequest | undefined): string | null {
  if (!req) return null
  const raw = req.webhookKey
    ? req.webhookKey
    : req.title.startsWith('#')
      ? req.title.replace(` ${hookName}`, '')
      : null
  if (!raw) return null
  if (!req.webhookKey && !/^#\d+$/.test(raw)) return null
  const cleaned = cleanSingleLine(raw, 48)
  if (!cleaned || /:\/\/|[a-z0-9_-]{32,}/iu.test(cleaned)) return null
  return cleaned
}

function safeDelivery(
  item: BotWebhookDelivery,
  hookName: string,
  requests: ReadonlyMap<string, CachedWebhookRequest> | undefined,
): WireWebhookDelivery {
  const cause =
    typeof item.cause === 'string' && KNOWN_CAUSES.has(item.cause)
      ? (item.cause as BotWebhookCause)
      : null
  const result =
    item.result === 'done' || item.result === 'failed' || item.result === 'stopped'
      ? item.result
      : null
  const req = item.requestId ? requests?.get(item.requestId) : undefined
  const canOpenSession = Boolean(
    item.requestId && (req ? !req.remoteHost && req.sessionId !== null : true),
  )
  return {
    at: nonNegInt(item.at),
    status: item.status,
    cause,
    outcome:
      item.outcome === 'opened' || item.outcome === 'joined' || item.outcome === 'repeat'
        ? item.outcome
        : null,
    result,
    callback: item.callback === 'sent' || item.callback === 'failed' ? item.callback : null,
    canOpenSession,
    workMark: safeWorkMark(hookName, req),
  }
}

export function buildWebhookCurlExample(
  url: string,
  authMode: BotWebhookAuthMode,
  authHeader?: string | null,
): string {
  const json = `-H "Content-Type: application/json"`
  const data = `-d '{"event":"deploy_failed"}'`
  if (authMode === 'none') {
    return [`curl -X POST '${url}' \\`, `  ${json} \\`, `  ${data}`].join('\n')
  }
  if (authMode === 'token') {
    const header = authHeader ? `${authHeader}: $SECRET` : 'Authorization: Bearer $SECRET'
    return [
      `curl -X POST '${url}' \\`,
      `  -H "${header}" \\`,
      `  ${json} \\`,
      `  ${data}`,
      ``,
      `# ${authHeader ? 'Or' : 'Where no header can be set'}`,
      `curl -X POST "${url}?token=$SECRET" \\`,
      `  ${json} \\`,
      `  ${data}`,
    ].join('\n')
  }
  return [
    'ts=$(date +%s)',
    `body='{"event":"deploy_failed"}'`,
    `sig=$(printf '%s.%s' "$ts" "$body" | openssl dgst -sha256 -hmac "$SECRET" | sed 's/^.* //')`,
    `curl -X POST '${url}' \\`,
    `  -H "X-Kettu-Timestamp: $ts" \\`,
    `  -H "X-Kettu-Signature: sha256=$sig" \\`,
    `  ${json} \\`,
    `  -d "$body"`,
  ].join('\n')
}

function parseProjectIndex(
  raw: unknown,
  projects: readonly BotChannelProject[],
): BotChannelProject | null {
  if (raw === null) return null
  check(typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0 && raw < projects.length)
  return projects[raw]!
}

function parseWebhookName(raw: unknown): string {
  check(typeof raw === 'string' && !hasForbiddenControl(raw, false))
  const trimmed = raw.trim()
  check(trimmed.length > 0 && trimmed.length <= BOT_WEBHOOK_NAME_CHARS)
  return trimmed
}

function parseWebhookInstruction(raw: unknown): string {
  check(typeof raw === 'string' && !hasForbiddenControl(raw, true))
  const trimmed = raw.trim()
  check(trimmed.length > 0 && trimmed.length <= BOT_WEBHOOK_INSTRUCTION_CHARS)
  return trimmed
}

function parseCallbackUrl(raw: unknown): string | null {
  if (raw === null) return null
  check(typeof raw === 'string' && !hasForbiddenControl(raw, false))
  const trimmed = raw.trim()
  if (!trimmed) return null
  check(trimmed.length <= BOT_WEBHOOK_URL_CHARS)
  const cleaned = cleanBotWebhookUrl(trimmed)
  check(cleaned !== null)
  return cleaned
}

function parseAuthHeader(raw: unknown): string | null {
  if (raw === null) return null
  check(typeof raw === 'string' && !hasForbiddenControl(raw, false))
  const trimmed = raw.trim()
  if (!trimmed) return null
  check(trimmed.length <= BOT_WEBHOOK_AUTH_HEADER_CHARS)
  const cleaned = cleanBotWebhookAuthHeader(trimmed)
  check(cleaned !== null)
  return cleaned
}

function parseStartAgent(raw: unknown): BotChatStart | null {
  if (raw === null) return null
  check(typeof raw === 'string' && isAgentId(raw) && harnessOf(raw) !== 'fake-agent')
  return { agentId: raw }
}

function parseCallsPerMinute(raw: unknown): number | null {
  if (raw === null) return null
  check(
    typeof raw === 'number' &&
      Number.isInteger(raw) &&
      raw >= 1 &&
      raw <= BOT_WEBHOOK_CALLS_PER_MINUTE_MAX,
  )
  return raw
}

function mergeDeliveries(
  latest: readonly BotWebhookDelivery[],
  extra: readonly BotWebhookDelivery[],
): BotWebhookDelivery[] {
  const out: BotWebhookDelivery[] = []
  const seen = new Set<string>()
  for (const item of [...latest, ...extra]) {
    if (!item || typeof item.id !== 'string' || !item.id || seen.has(item.id)) continue
    seen.add(item.id)
    out.push(item)
  }
  out.sort((a, b) => b.at - a.at || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0))
  return out.slice(0, MAX_KEPT_LOADED_CALLS)
}

export class BotWebhookController {
  private madeSecret?: EphemeralSecret
  private readonly callsPages = new Map<string, LoadedCallsPage>()
  private readonly requestCache = new Map<string, Map<string, CachedWebhookRequest>>()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly now: () => number,
    private readonly copy: (
      text: string,
      signal: AbortSignal,
    ) => Promise<void> = copyRecoveryCodeToClipboard,
  ) {}

  private pageKey(botId: string, webhookId: string) {
    return `${botId}\n${webhookId}`
  }

  private cacheRequests(botId: string, requests: readonly BotRequest[] | undefined) {
    if (!Array.isArray(requests) || requests.length === 0) return
    let map = this.requestCache.get(botId)
    if (!map) {
      map = new Map()
      this.requestCache.set(botId, map)
    }
    for (const req of requests) {
      if (!req || req.botId !== botId || typeof req.id !== 'string' || !req.id) continue
      const sessionId =
        typeof req.sessionId === 'string' &&
        req.sessionId.length > 0 &&
        !hasForbiddenControl(req.sessionId, false)
          ? req.sessionId
          : null
      const webhookKey =
        req.source?.kind === 'webhook' && typeof req.source.webhookKey === 'string'
          ? req.source.webhookKey
          : null
      map.set(req.id, {
        id: req.id,
        sessionId,
        remoteHost: req.targetHostId !== null,
        title: typeof req.title === 'string' ? req.title : '',
        webhookKey,
      })
    }
  }

  async primeRequests(bot: BotView): Promise<void> {
    if (!Array.isArray(bot.webhooks) || bot.webhooks.length === 0) return
    const normalized = normalizeBotWebhookDeliveries(bot.webhookDeliveries)
    const map = this.requestCache.get(bot.id)
    const needsLookup = normalized.some((d) => d.requestId && !map?.has(d.requestId))
    if (!needsLookup) return
    try {
      const res = await this.ctx.port.request('bots.requests', { botId: bot.id, limit: 60 })
      this.cacheRequests(bot.id, res?.requests)
    } catch {
      // Best-effort prefetch: click-time resolution still handles individual deliveries.
    }
  }

  clearSecret(botId?: string) {
    if (!this.madeSecret) return
    if (!botId || this.madeSecret.botId === botId) {
      this.madeSecret = undefined
    }
  }

  clearBot(botId?: string) {
    this.clearSecret(botId)
    if (!botId) {
      this.callsPages.clear()
      this.requestCache.clear()
      return
    }
    this.requestCache.delete(botId)
    const prefix = `${botId}\n`
    for (const key of [...this.callsPages.keys()]) {
      if (key.startsWith(prefix)) this.callsPages.delete(key)
    }
  }

  private activeSecret(botId: string): EphemeralSecret | null {
    if (!this.madeSecret) return null
    if (this.madeSecret.botId !== botId || this.madeSecret.expires <= this.now()) {
      this.madeSecret = undefined
      return null
    }
    return this.madeSecret
  }

  project(bot: BotView, projects: readonly BotChannelProject[]): ProjectedWebhooks {
    const baseUrl =
      typeof bot.webhookBaseUrl === 'string' && bot.webhookBaseUrl.trim()
        ? bot.webhookBaseUrl.trim()
        : null
    const source =
      bot.webhookSource === 'official' || bot.webhookSource === 'own-relay'
        ? bot.webhookSource
        : null
    const unavailable =
      bot.webhookUnavailable === 'own_relay_upgrade_required' ? bot.webhookUnavailable : null
    const tunable = bot.webhookBursts !== undefined

    const rawHooks = Array.isArray(bot.webhooks) ? bot.webhooks.slice(0, MAX_WEBHOOKS) : []
    const hookIds = new Set(rawHooks.map((h) => h.id))

    const normalized = normalizeBotWebhookDeliveries(bot.webhookDeliveries)
    const latestByHook = new Map<string, BotWebhookDelivery[]>()
    for (const item of normalized) {
      if (!hookIds.has(item.webhookId)) continue
      const list = latestByHook.get(item.webhookId) ?? []
      if (list.length >= BOT_VIEW_WEBHOOK_CALLS) continue
      list.push(item)
      latestByHook.set(item.webhookId, list)
    }

    const burstsByHook = new Map<string, WireWebhookBurst>()
    if (Array.isArray(bot.webhookBursts)) {
      for (const burst of bot.webhookBursts) {
        if (
          burst &&
          typeof burst.webhookId === 'string' &&
          hookIds.has(burst.webhookId) &&
          typeof burst.calls === 'number' &&
          burst.calls > 0
        ) {
          burstsByHook.set(burst.webhookId, {
            at: nonNegInt(burst.at),
            calls: nonNegInt(burst.calls),
          })
        }
      }
    }

    const projectIndexByKey = new Map(projects.map((p, idx) => [projectKey(p), idx]))
    const rows: ProjectedWebhookRow[] = rawHooks.map((hook) => {
      const authMode: BotWebhookAuthMode = isBotWebhookAuthMode(hook.authMode)
        ? hook.authMode
        : 'signature'
      const authHeader = cleanBotWebhookAuthHeader(hook.authHeader)
      const grantHeld = botGrantHold(bot, { kind: 'webhook', webhookId: hook.id }) !== undefined
      const rawMaxLevel: BotGrantLevel = isBotGrantLevel(hook.maxLevel) ? hook.maxLevel : 'read'
      const maxLevel: BotGrantLevel = botWebhookCeiling(bot, {
        id: hook.id,
        maxLevel: rawMaxLevel,
      })
      const projectIdx = hook.project
        ? (projectIndexByKey.get(projectKey(hook.project)) ?? null)
        : null
      const startAgentId: AgentId | null =
        hook.start?.agentId &&
        isAgentId(hook.start.agentId) &&
        harnessOf(hook.start.agentId) !== 'fake-agent'
          ? hook.start.agentId
          : null
      const callsPerMinute = optPositiveInt(hook.callsPerMinute, BOT_WEBHOOK_CALLS_PER_MINUTE_MAX)
      const sessionIdleMinutes = optPositiveInt(hook.sessionIdleMinutes, 10_080)
      const callbackDisplay = sanitizeCallbackDisplay(hook.callbackUrl)

      const latest = latestByHook.get(hook.id) ?? []
      const page = this.callsPages.get(this.pageKey(bot.id, hook.id))
      const combined = page ? mergeDeliveries(latest, page.calls) : latest
      const hasMoreCalls = page
        ? !page.exhausted && page.before !== null
        : latest.length >= BOT_VIEW_WEBHOOK_CALLS

      const requestsForBot = this.requestCache.get(bot.id)
      const entry: WireWebhookEntry = {
        name: cleanSingleLine(hook.name, BOT_WEBHOOK_NAME_CHARS) || 'Webhook',
        instruction: cleanMultiline(hook.instruction, BOT_WEBHOOK_INSTRUCTION_CHARS),
        enabled: hook.enabled === true,
        maxLevel,
        grantHeld,
        authMode,
        authHeader,
        hasCallback: Boolean(hook.callbackUrl),
        callbackDisplay,
        projectIndex: projectIdx,
        startAgentId,
        callsPerMinute,
        sessionIdleMinutes,
        burst: callsPerMinute === null ? (burstsByHook.get(hook.id) ?? null) : null,
        createdAt: nonNegInt(hook.createdAt),
        secretAt: nonNegInt(hook.secretAt),
        deliveries: combined.map((d) => safeDelivery(d, hook.name, requestsForBot)),
        hasMoreCalls,
      }
      const signature = JSON.stringify([
        hook.id,
        hook.name,
        hook.instruction,
        hook.enabled,
        rawMaxLevel,
        grantHeld,
        authMode,
        authHeader,
        hook.callbackUrl ?? null,
        hook.project ? projectKey(hook.project) : null,
        startAgentId,
        callsPerMinute,
        sessionIdleMinutes,
        hook.secretAt,
        combined.map((d) => d.id),
      ])
      return { hook, entry, deliveries: combined, signature }
    })

    let madeSecret: WireMadeSecret | null = null
    const held = this.activeSecret(bot.id)
    if (held) {
      const idx = rows.findIndex((row) => row.hook.id === held.webhookId)
      if (idx >= 0) {
        const current = rows[idx]!.entry
        held.authMode = current.authMode
        held.authHeader = current.authHeader
        madeSecret = {
          webhookIndex: idx,
          authMode: current.authMode,
          authHeader: current.authHeader,
          hasTokenUrl: current.authMode === 'token' && Boolean(held.url),
          hasAddress: Boolean(held.url),
        }
      } else {
        this.madeSecret = undefined
      }
    }

    return {
      baseUrl,
      rows,
      snapshot: {
        available: baseUrl !== null,
        addressMask: maskBaseUrl(baseUrl),
        source,
        unavailable,
        tunable,
        maxCount: MAX_WEBHOOKS,
        entries: rows.map((row) => row.entry),
        madeSecret,
      },
    }
  }

  async loadMoreCalls(
    botId: string,
    row: ProjectedWebhookRow,
    latestRaw: readonly BotWebhookDelivery[] | undefined,
  ): Promise<void> {
    const key = this.pageKey(botId, row.hook.id)
    const existing = this.callsPages.get(key)
    let before: BotPageCursor | null = existing?.before ?? null
    if (!existing) {
      const latest = normalizeBotWebhookDeliveries(latestRaw).filter(
        (d) => d.webhookId === row.hook.id,
      )
      const tail = latest.at(-1)
      if (tail) before = { at: tail.at, id: tail.id }
    } else if (existing.exhausted || !existing.before) {
      return
    }

    const result = await this.ctx.port.request('bots.webhookCalls', {
      botId,
      webhookId: row.hook.id,
      ...(before ? { before } : {}),
      limit: MAX_CALLS_PAGE,
    })
    this.cacheRequests(botId, result.requests)
    const received = normalizeBotWebhookDeliveries(result.calls).filter(
      (d) => d.webhookId === row.hook.id,
    )
    const nextBefore =
      result.before &&
      typeof result.before.at === 'number' &&
      Number.isFinite(result.before.at) &&
      typeof result.before.id === 'string' &&
      result.before.id.length > 0
        ? { at: result.before.at, id: result.before.id }
        : null
    const merged = mergeDeliveries(existing?.calls ?? [], received)
    this.callsPages.set(key, {
      calls: merged,
      before: nextBefore,
      exhausted: nextBefore === null || merged.length >= MAX_KEPT_LOADED_CALLS,
    })
  }

  async create(
    botId: string,
    projected: ProjectedWebhooks,
    projects: readonly BotChannelProject[],
    rawWebhook: unknown,
  ): Promise<{ webhookId: string }> {
    allowed(projected.baseUrl !== null)
    check(projected.rows.length < MAX_WEBHOOKS)
    check(isRecord(rawWebhook))
    assertKeys(rawWebhook, CREATE_KEYS)

    const webhook: BotWebhookInput = {
      name: parseWebhookName(rawWebhook.name),
      instruction: parseWebhookInstruction(rawWebhook.instruction),
    }
    if (rawWebhook.projectIndex !== undefined) {
      webhook.project = parseProjectIndex(rawWebhook.projectIndex, projects)
    }
    if (rawWebhook.authMode !== undefined) {
      check(isBotWebhookAuthMode(rawWebhook.authMode))
      webhook.authMode = rawWebhook.authMode
    }
    if (rawWebhook.authHeader !== undefined) {
      webhook.authHeader = parseAuthHeader(rawWebhook.authHeader)
    }
    if (rawWebhook.maxLevel !== undefined) {
      check(isBotGrantLevel(rawWebhook.maxLevel))
      webhook.maxLevel = rawWebhook.maxLevel
    }
    if (rawWebhook.callbackUrl !== undefined) {
      webhook.callbackUrl = parseCallbackUrl(rawWebhook.callbackUrl)
    }
    if (rawWebhook.startAgentId !== undefined) {
      webhook.start = parseStartAgent(rawWebhook.startAgentId)
    }
    if (rawWebhook.callsPerMinute !== undefined) {
      webhook.callsPerMinute = parseCallsPerMinute(rawWebhook.callsPerMinute)
    }

    const result = await this.ctx.port.request('bots.webhookCreate', { botId, webhook })
    check(
      typeof result.webhookId === 'string' &&
        result.webhookId.length > 0 &&
        typeof result.url === 'string' &&
        result.url.length > 0 &&
        typeof result.secret === 'string' &&
        result.secret.length > 0,
    )
    const authMode: BotWebhookAuthMode = webhook.authMode ?? 'signature'
    this.madeSecret = {
      botId,
      webhookId: result.webhookId,
      url: result.url,
      secret: result.secret,
      authMode,
      authHeader: webhook.authHeader ?? null,
      expires: this.now() + ONE_TIME_SECRET_TTL_MS,
    }
    return { webhookId: result.webhookId }
  }

  async update(
    botId: string,
    row: ProjectedWebhookRow,
    projects: readonly BotChannelProject[],
    rawChanges: unknown,
  ): Promise<void> {
    check(isRecord(rawChanges))
    assertKeys(rawChanges, UPDATE_KEYS)
    const changes: Partial<BotWebhookInput> = {}
    let changed = false

    if (rawChanges.name !== undefined) {
      changes.name = parseWebhookName(rawChanges.name)
      changed = true
    }
    if (rawChanges.instruction !== undefined) {
      changes.instruction = parseWebhookInstruction(rawChanges.instruction)
      changed = true
    }
    if (rawChanges.enabled !== undefined) {
      check(typeof rawChanges.enabled === 'boolean')
      changes.enabled = rawChanges.enabled
      changed = true
    }
    if (rawChanges.maxLevel !== undefined) {
      check(isBotGrantLevel(rawChanges.maxLevel))
      changes.maxLevel = rawChanges.maxLevel
      changed = true
    }
    if (rawChanges.authMode !== undefined) {
      check(isBotWebhookAuthMode(rawChanges.authMode))
      changes.authMode = rawChanges.authMode
      changed = true
    }
    if (rawChanges.authHeader !== undefined) {
      changes.authHeader = parseAuthHeader(rawChanges.authHeader)
      changed = true
    }
    if (rawChanges.callbackUrl !== undefined) {
      changes.callbackUrl = parseCallbackUrl(rawChanges.callbackUrl)
      changed = true
    }
    if (rawChanges.projectIndex !== undefined) {
      changes.project = parseProjectIndex(rawChanges.projectIndex, projects)
      changed = true
    }
    if (rawChanges.startAgentId !== undefined) {
      changes.start = parseStartAgent(rawChanges.startAgentId)
      changed = true
    }
    if (rawChanges.callsPerMinute !== undefined) {
      changes.callsPerMinute = parseCallsPerMinute(rawChanges.callsPerMinute)
      changed = true
    }
    if (rawChanges.sessionIdleMinutes !== undefined) {
      // Upstream only allows turning legacy sessionIdleMinutes off (null).
      check(rawChanges.sessionIdleMinutes === null)
      changes.sessionIdleMinutes = null
      changed = true
    }
    check(changed)

    await this.ctx.port.request('bots.webhookUpdate', {
      botId,
      webhookId: row.hook.id,
      changes,
    })

    if (this.madeSecret?.botId === botId && this.madeSecret.webhookId === row.hook.id) {
      if (changes.authMode !== undefined) this.madeSecret.authMode = changes.authMode
      if (changes.authHeader !== undefined) this.madeSecret.authHeader = changes.authHeader
    }
  }

  async confirmGrant(botId: string, row: ProjectedWebhookRow): Promise<void> {
    allowed(row.entry.grantHeld)
    await this.ctx.port.request('bots.grantConfirm', {
      botId,
      grant: { kind: 'webhook', webhookId: row.hook.id },
    })
  }

  async rotate(
    botId: string,
    projected: ProjectedWebhooks,
    row: ProjectedWebhookRow,
  ): Promise<void> {
    allowed(projected.baseUrl !== null)
    const result = await this.ctx.port.request('bots.webhookRotate', {
      botId,
      webhookId: row.hook.id,
    })
    check(
      typeof result.url === 'string' &&
        result.url.length > 0 &&
        typeof result.secret === 'string' &&
        result.secret.length > 0,
    )
    this.madeSecret = {
      botId,
      webhookId: row.hook.id,
      url: result.url,
      secret: result.secret,
      authMode: row.entry.authMode,
      authHeader: row.entry.authHeader,
      expires: this.now() + ONE_TIME_SECRET_TTL_MS,
    }
  }

  async remove(botId: string, row: ProjectedWebhookRow): Promise<void> {
    await this.ctx.port.request('bots.webhookRemove', {
      botId,
      webhookId: row.hook.id,
    })
    this.callsPages.delete(this.pageKey(botId, row.hook.id))
    if (this.madeSecret?.botId === botId && this.madeSecret.webhookId === row.hook.id) {
      this.madeSecret = undefined
    }
  }

  async resolveDeliverySession(
    botId: string,
    row: ProjectedWebhookRow,
    itemIndex: unknown,
  ): Promise<WireWebhookOpenTarget> {
    check(
      typeof itemIndex === 'number' &&
        Number.isSafeInteger(itemIndex) &&
        itemIndex >= 0 &&
        itemIndex < row.deliveries.length,
    )
    const delivery = row.deliveries[itemIndex]!
    if (!delivery.requestId) throw new PreviewError('not_found')
    let cached = this.requestCache.get(botId)?.get(delivery.requestId)
    if (!cached) {
      const res = await this.ctx.port.request('bots.requests', {
        botId,
        requestId: delivery.requestId,
      })
      this.cacheRequests(botId, res?.requests)
      cached = this.requestCache.get(botId)?.get(delivery.requestId)
    }
    if (!cached) throw new PreviewError('not_found')
    allowed(!cached.remoteHost)
    if (!cached.sessionId) throw new PreviewError('not_found')
    return {
      kind: 'session',
      botId,
      sessionId: cached.sessionId,
    }
  }

  async copyValue(
    botId: string,
    projected: ProjectedWebhooks,
    row: ProjectedWebhookRow,
    rawKind: unknown,
    signal: AbortSignal,
  ): Promise<WebhookCopyKind> {
    check(typeof rawKind === 'string' && COPY_KINDS.has(rawKind as WebhookCopyKind))
    const kind = rawKind as WebhookCopyKind
    const hookUrl = projected.baseUrl ? `${projected.baseUrl}${row.hook.id}` : null
    if (kind === 'url') {
      allowed(hookUrl !== null)
      await this.copy(hookUrl, signal)
      return kind
    }
    if (kind === 'example') {
      const example = buildWebhookCurlExample(
        hookUrl ?? 'https://…',
        row.entry.authMode,
        row.entry.authHeader,
      )
      await this.copy(example, signal)
      return kind
    }
    const held = this.activeSecret(botId)
    allowed(held !== null && held.webhookId === row.hook.id)
    if (kind === 'secret') {
      await this.copy(held.secret, signal)
      return kind
    }
    allowed(row.entry.authMode === 'token' && Boolean(held.url))
    await this.copy(`${held.url}?token=${encodeURIComponent(held.secret)}`, signal)
    return kind
  }
}
