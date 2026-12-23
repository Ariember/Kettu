// Installed plugin contributions service for GPUI --live mode.
// Drives real host RPCs for `plugins.refs`, `plugins.mentionSearch`, `plugins.linkCard`,
// and `plugins.resources` with strict action/parameter validation, output clamping,
// secret/log redaction, and coalesced `plugins.changed` notifications.
import type { HostEvent } from '@shared/agent-host'
import { redactLogText } from '@shared/log/process-log'
import {
  isPluginLinkCardTemplate,
  mentionWord,
  parseLinkPattern,
  PLUGIN_REF_ID,
  PLUGIN_REF_LIMITS,
  type PluginLinkCard,
  type PluginLinkCardField,
  type PluginLinkCardFooter,
  type PluginLinkCardMedia,
  type PluginLinkCardTemplate,
  type PluginLinkDecl,
  type PluginMentionDecl,
  type PluginMentionItem,
  type PluginRefSource,
} from '@shared/plugin-refs'
import type { PluginViewBadge, PluginViewError, PluginViewTone } from '@shared/plugin-views'
import { PLUGIN_ID, pluginText, type PluginResource } from '@shared/plugins'
import { portErrorCode } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const EVENT_COALESCE_MS = 400
const MAX_URL_CHARS = PLUGIN_REF_LIMITS.cardImageUrl
const MAX_RESOURCE_ITEMS = 128
const MAX_DATA_IMAGE_URL_CHARS = Math.ceil((PLUGIN_REF_LIMITS.cardImageBytes * 4) / 3) + 64
const SAFE_DATA_IMAGE_RE = /^data:image\/(?:png|jpeg|webp);base64,[A-Za-z0-9+/=]+$/

const REFS_KEYS = new Set(['action'])
const MENTION_SEARCH_KEYS = new Set(['action', 'pluginId', 'source', 'query'])
const LINK_CARD_KEYS = new Set(['action', 'pluginId', 'link', 'url'])
const RESOURCES_KEYS = new Set(['action', 'kind'])

export type ContributionResourceKind = 'commands' | 'roles' | 'themes' | 'templates'

const RESOURCE_KINDS: readonly ContributionResourceKind[] = [
  'commands',
  'roles',
  'themes',
  'templates',
]

type ParsedContributionsRequest =
  | { action: 'contributions.refs' }
  | {
      action: 'contributions.mentionSearch'
      pluginId: string
      source: string
      query: string
    }
  | {
      action: 'contributions.linkCard'
      pluginId: string
      link: string
      url: string
    }
  | {
      action: 'contributions.resources'
      kind: ContributionResourceKind | 'all'
    }

export interface WireContributionMentionDecl {
  id: string
  title: string
  icon: string | null
}

export interface WireContributionLinkDecl {
  id: string
  patterns: string[]
  icon: string | null
}

export interface WireContributionRefSource {
  pluginId: string
  name: string
  title: string
  icon: string | null
  revision: string | null
  mentions: WireContributionMentionDecl[]
  links: WireContributionLinkDecl[]
  tools: string[]
}

export interface WireContributionError {
  code: string
  detail: string | null
}

export interface WireContributionMentionItem {
  id: string
  title: string
  subtitle: string | null
  end: string | null
  icon: string | null
  word: string
}

export interface WireContributionLinkBadge {
  text: string
  tone: PluginViewTone
}

export interface WireContributionLinkField {
  label: string
  value: string
  mono: boolean
  tone: PluginViewTone | null
}

export interface WireContributionLinkMedia {
  src: string
  alt: string
}

export interface WireContributionLinkFooter {
  text: string
  secondary: string | null
  image: string | null
  tag: string | null
}

export interface WireContributionLinkCard {
  template: PluginLinkCardTemplate
  label: string | null
  end: string | null
  title: string
  subtitle: string | null
  icon: string | null
  badges: WireContributionLinkBadge[]
  fields: WireContributionLinkField[]
  body: string | null
  media: WireContributionLinkMedia | null
  footer: WireContributionLinkFooter | null
}

export interface WireContributionResource {
  kind: ContributionResourceKind
  pluginId: string
  pluginName: string
  pluginTitle: string
  name: string
  title: string
  description: string
  fileLabel: string
  qualifiedCommand: string | null
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function assertAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
    .replace(/\bBearer\s+\S+/gi, 'Bearer [redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > maxLen) {
    clean = clean.slice(0, maxLen - 1).trimEnd() + '…'
  }
  return clean
}

function sanitizeErrorDetail(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const redacted = redactLogText(value)
  const clean = sanitizeText(redacted, PLUGIN_REF_LIMITS.error)
  return clean.length > 0 ? clean : null
}

function safeToken(value: unknown, maxLen = 64): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen) return null
  if (/[\p{Cc}\ud800-\udfff]/u.test(trimmed)) return null
  return trimmed
}

function safeDataImageUrl(value: unknown): string | null {
  if (typeof value !== 'string') return null
  if (value.length === 0 || value.length > MAX_DATA_IMAGE_URL_CHARS) return null
  return SAFE_DATA_IMAGE_RE.test(value) ? value : null
}

function normalizeTone(value: unknown): PluginViewTone {
  switch (value) {
    case 'success':
    case 'danger':
    case 'warning':
    case 'info':
    case 'neutral':
      return value
    default:
      return 'neutral'
  }
}

function isUnsupportedRpcError(error: unknown): boolean {
  const rawCode = portErrorCode(error)
  if (
    rawCode === 'method_not_found' ||
    rawCode === 'unknown_method' ||
    rawCode === 'not_found' ||
    rawCode === 'unsupported' ||
    rawCode === 'unsupported_method'
  ) {
    return true
  }
  const code = toSafeErrorCode(error, 'request_failed')
  if (code === 'not_found' || code === 'unsupported_version' || code === 'invalid_request') {
    return true
  }
  if (error instanceof Error && /unknown method|not implemented/i.test(error.message)) {
    return true
  }
  return false
}

function isSafeHttpsUrl(raw: string): boolean {
  if (raw.length === 0 || raw.length > MAX_URL_CHARS) return false
  if (/[\s\p{Cc}\ud800-\udfff]/u.test(raw)) return false
  const parsed = URL.parse(raw)
  if (!parsed) return false
  return parsed.protocol === 'https:' && !parsed.username && !parsed.password && !parsed.port
}

function projectViewError(error: PluginViewError | undefined): WireContributionError {
  const code = safeToken(error?.code, 40) ?? 'failed'
  return {
    code,
    detail: sanitizeErrorDetail(error?.detail),
  }
}

function projectMentionDecl(
  decl: PluginMentionDecl,
  fallbackTitle: string,
  locale: string,
): WireContributionMentionDecl | null {
  if (!decl || typeof decl.id !== 'string' || !PLUGIN_REF_ID.test(decl.id)) return null
  const title = sanitizeText(pluginText(decl.title ?? {}, fallbackTitle, locale), 120) || decl.id
  return {
    id: decl.id,
    title,
    icon: safeToken(decl.icon, 40),
  }
}

function projectLinkDecl(decl: PluginLinkDecl): WireContributionLinkDecl | null {
  if (!decl || typeof decl.id !== 'string' || !PLUGIN_REF_ID.test(decl.id)) return null
  const patterns: string[] = []
  for (const pat of (Array.isArray(decl.patterns) ? decl.patterns : []).slice(
    0,
    PLUGIN_REF_LIMITS.patterns,
  )) {
    if (typeof pat === 'string' && parseLinkPattern(pat) !== null) {
      patterns.push(pat)
    }
  }
  if (patterns.length === 0) return null
  return {
    id: decl.id,
    patterns,
    icon: safeToken(decl.icon, 40),
  }
}

function projectRefSource(
  source: PluginRefSource,
  locale: string,
): WireContributionRefSource | null {
  if (!source || typeof source.pluginId !== 'string' || !PLUGIN_ID.test(source.pluginId)) {
    return null
  }
  const title = sanitizeText(source.title || source.name, 160) || source.pluginId
  const name = safeToken(source.name, 80) ?? source.pluginId
  const mentions = (Array.isArray(source.mentions) ? source.mentions : [])
    .slice(0, PLUGIN_REF_LIMITS.mentions)
    .map((m) => projectMentionDecl(m, title, locale))
    .filter((m): m is WireContributionMentionDecl => m !== null)
  const links = (Array.isArray(source.links) ? source.links : [])
    .slice(0, PLUGIN_REF_LIMITS.links)
    .map(projectLinkDecl)
    .filter((l): l is WireContributionLinkDecl => l !== null)
  const tools = (Array.isArray(source.tools) ? source.tools : [])
    .slice(0, 64)
    .map((t) => safeToken(t, 64))
    .filter((t): t is string => t !== null)

  return {
    pluginId: source.pluginId,
    name,
    title,
    icon: safeDataImageUrl(source.icon),
    revision: safeToken(source.revision, 80),
    mentions,
    links,
    tools,
  }
}

function projectMentionItem(item: PluginMentionItem): WireContributionMentionItem | null {
  if (!item || typeof item.id !== 'string' || typeof item.title !== 'string') return null
  const id = safeToken(item.id, PLUGIN_REF_LIMITS.itemId)
  const title = sanitizeText(item.title, PLUGIN_REF_LIMITS.itemTitle)
  if (!id || !title) return null
  const subtitle = item.subtitle
    ? sanitizeText(item.subtitle, PLUGIN_REF_LIMITS.itemSubtitle) || null
    : null
  const end = item.end ? sanitizeText(item.end, PLUGIN_REF_LIMITS.itemEnd) || null : null
  const word = mentionWord({ id, title, ...(item.word ? { word: item.word } : {}) })
  return {
    id,
    title,
    subtitle,
    end,
    icon: safeToken(item.icon, 40),
    word,
  }
}

function projectLinkBadge(badge: PluginViewBadge): WireContributionLinkBadge | null {
  if (!badge || typeof badge.text !== 'string') return null
  const text = sanitizeText(badge.text, PLUGIN_REF_LIMITS.badgeText)
  if (!text) return null
  return { text, tone: normalizeTone(badge.tone) }
}

function projectLinkField(field: PluginLinkCardField): WireContributionLinkField | null {
  if (!field || typeof field.label !== 'string' || typeof field.value !== 'string') return null
  const label = sanitizeText(field.label, PLUGIN_REF_LIMITS.fieldLabel)
  const value = sanitizeText(field.value, PLUGIN_REF_LIMITS.fieldValue)
  if (!label || !value) return null
  return {
    label,
    value,
    mono: field.mono === true,
    tone: field.tone ? normalizeTone(field.tone) : null,
  }
}

function projectLinkMedia(
  media: PluginLinkCardMedia | undefined,
): WireContributionLinkMedia | null {
  if (!media) return null
  const src = safeDataImageUrl(media.src)
  if (!src) return null
  return {
    src,
    alt: sanitizeText(media.alt ?? '', PLUGIN_REF_LIMITS.cardMediaAlt),
  }
}

function projectLinkFooter(
  footer: PluginLinkCardFooter | undefined,
): WireContributionLinkFooter | null {
  if (!footer || typeof footer.text !== 'string') return null
  const text = sanitizeText(footer.text, PLUGIN_REF_LIMITS.cardFooterText)
  if (!text) return null
  return {
    text,
    secondary: footer.secondary
      ? sanitizeText(footer.secondary, PLUGIN_REF_LIMITS.cardFooterSecondary) || null
      : null,
    image: safeDataImageUrl(footer.image),
    tag: footer.tag ? sanitizeText(footer.tag, PLUGIN_REF_LIMITS.cardFooterTag) || null : null,
  }
}

function projectLinkCard(card: PluginLinkCard): WireContributionLinkCard | null {
  if (!card || typeof card.title !== 'string') return null
  const title = sanitizeText(card.title, PLUGIN_REF_LIMITS.cardTitle)
  if (!title) return null
  const template: PluginLinkCardTemplate = isPluginLinkCardTemplate(card.template)
    ? card.template
    : 'summary'
  const badges = (Array.isArray(card.badges) ? card.badges : [])
    .slice(0, PLUGIN_REF_LIMITS.cardBadges)
    .map(projectLinkBadge)
    .filter((b): b is WireContributionLinkBadge => b !== null)
  const fields = (Array.isArray(card.fields) ? card.fields : [])
    .slice(0, PLUGIN_REF_LIMITS.cardFields)
    .map(projectLinkField)
    .filter((f): f is WireContributionLinkField => f !== null)

  return {
    template,
    label: card.label ? sanitizeText(card.label, PLUGIN_REF_LIMITS.cardLabel) || null : null,
    end: card.end ? sanitizeText(card.end, PLUGIN_REF_LIMITS.cardEnd) || null : null,
    title,
    subtitle: card.subtitle
      ? sanitizeText(card.subtitle, PLUGIN_REF_LIMITS.cardSubtitle) || null
      : null,
    icon: safeToken(card.icon, 40),
    badges,
    fields,
    body: card.body ? sanitizeText(card.body, PLUGIN_REF_LIMITS.cardBody) || null : null,
    media: projectLinkMedia(card.media),
    footer: projectLinkFooter(card.footer),
  }
}

function projectResource(
  kind: ContributionResourceKind,
  item: PluginResource,
): WireContributionResource | null {
  if (!item || typeof item.pluginId !== 'string' || !PLUGIN_ID.test(item.pluginId)) return null
  const name = safeToken(item.name, 120)
  if (!name) return null
  const pluginName = safeToken(item.pluginName, 80) ?? item.pluginId
  const pluginTitle = sanitizeText(item.plugin || pluginName, 120) || pluginName
  const title = sanitizeText(item.title || name, 160) || name
  const description = sanitizeText(item.description ?? '', 300)
  const fileLabel = sanitizeText(item.file ?? '', 512)
  const cleanCmd = name.replace(/^\/+/, '')
  const qualifiedCommand = kind === 'commands' && cleanCmd ? `/${cleanCmd}` : null
  return {
    kind,
    pluginId: item.pluginId,
    pluginName,
    pluginTitle,
    name,
    title,
    description,
    fileLabel,
    qualifiedCommand,
  }
}

export class MarketContributions {
  private closing = false
  private lastSources = new Map<string, string>()
  private lastEmitAt = 0
  private emitTimer: ReturnType<typeof setTimeout> | null = null

  constructor(
    private readonly ctx: ServiceContext,
    private readonly now: () => number = () => Date.now(),
  ) {}

  private parseRequest(data: unknown): ParsedContributionsRequest {
    if (!isPlainRecord(data)) throw new PreviewError('invalid_request')
    const action = data.action
    if (typeof action !== 'string' || !action.startsWith('contributions.')) {
      throw new PreviewError('invalid_request')
    }

    switch (action) {
      case 'contributions.refs':
        assertAllowedKeys(data, REFS_KEYS)
        return { action }

      case 'contributions.mentionSearch': {
        assertAllowedKeys(data, MENTION_SEARCH_KEYS)
        const pluginId = data.pluginId
        const source = data.source
        const query = data.query
        if (
          typeof pluginId !== 'string' ||
          !PLUGIN_ID.test(pluginId) ||
          typeof source !== 'string' ||
          !PLUGIN_REF_ID.test(source) ||
          typeof query !== 'string' ||
          query.length > PLUGIN_REF_LIMITS.query
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId, source, query }
      }

      case 'contributions.linkCard': {
        assertAllowedKeys(data, LINK_CARD_KEYS)
        const pluginId = data.pluginId
        const link = data.link
        const url = data.url
        if (
          typeof pluginId !== 'string' ||
          !PLUGIN_ID.test(pluginId) ||
          typeof link !== 'string' ||
          !PLUGIN_REF_ID.test(link) ||
          typeof url !== 'string' ||
          !isSafeHttpsUrl(url)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId, link, url }
      }

      case 'contributions.resources': {
        assertAllowedKeys(data, RESOURCES_KEYS)
        const rawKind = data.kind
        if (rawKind === undefined || rawKind === 'all') {
          return { action, kind: 'all' }
        }
        if (
          rawKind !== 'commands' &&
          rawKind !== 'roles' &&
          rawKind !== 'themes' &&
          rawKind !== 'templates'
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action, kind: rawKind }
      }

      default:
        throw new PreviewError('invalid_request')
    }
  }

  private async handleRefs(): Promise<{
    action: 'contributions.refs'
    supported: boolean
    plugins: WireContributionRefSource[]
    invalidatedPluginIds: string[]
  }> {
    const locale = this.ctx.locale()
    let rawPlugins: PluginRefSource[] = []
    try {
      const res = await this.ctx.port.request('plugins.refs', undefined)
      if (Array.isArray(res?.plugins)) rawPlugins = res.plugins
    } catch (error) {
      if (isUnsupportedRpcError(error)) {
        return {
          action: 'contributions.refs',
          supported: false,
          plugins: [],
          invalidatedPluginIds: [],
        }
      }
      throw error
    }
    if (this.closing) throw new PreviewError('operation_restricted')

    const plugins = rawPlugins
      .map((s) => projectRefSource(s, locale))
      .filter((s): s is WireContributionRefSource => s !== null)

    const nextMap = new Map<string, string>()
    for (const item of plugins) {
      nextMap.set(item.pluginId, JSON.stringify(item))
    }
    const invalidatedPluginIds: string[] = []
    for (const [pluginId, serialized] of this.lastSources) {
      const next = nextMap.get(pluginId)
      if (next === undefined || next !== serialized) {
        invalidatedPluginIds.push(pluginId)
      }
    }
    this.lastSources = nextMap

    return {
      action: 'contributions.refs',
      supported: true,
      plugins,
      invalidatedPluginIds,
    }
  }

  private async handleMentionSearch(
    pluginId: string,
    source: string,
    query: string,
  ): Promise<
    | {
        action: 'contributions.mentionSearch'
        pluginId: string
        source: string
        query: string
        ok: true
        items: WireContributionMentionItem[]
        truncated: boolean
      }
    | {
        action: 'contributions.mentionSearch'
        pluginId: string
        source: string
        query: string
        ok: false
        error: WireContributionError
      }
  > {
    try {
      const res = await this.ctx.port.request('plugins.mentionSearch', {
        pluginId,
        source,
        query,
      })
      if (this.closing) throw new PreviewError('operation_restricted')
      if (!res || res.ok !== true) {
        return {
          action: 'contributions.mentionSearch',
          pluginId,
          source,
          query,
          ok: false,
          error: projectViewError(res && 'error' in res ? res.error : undefined),
        }
      }
      const items = (Array.isArray(res.items) ? res.items : [])
        .slice(0, PLUGIN_REF_LIMITS.items)
        .map(projectMentionItem)
        .filter((item): item is WireContributionMentionItem => item !== null)
      return {
        action: 'contributions.mentionSearch',
        pluginId,
        source,
        query,
        ok: true,
        items,
        truncated: res.truncated === true,
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      return {
        action: 'contributions.mentionSearch',
        pluginId,
        source,
        query,
        ok: false,
        error: {
          code: 'request_failed',
          detail: sanitizeErrorDetail(error instanceof Error ? error.message : String(error)),
        },
      }
    }
  }

  private async handleLinkCard(
    pluginId: string,
    link: string,
    url: string,
  ): Promise<
    | {
        action: 'contributions.linkCard'
        pluginId: string
        link: string
        url: string
        ok: true
        card: WireContributionLinkCard
      }
    | {
        action: 'contributions.linkCard'
        pluginId: string
        link: string
        url: string
        ok: false
        error: WireContributionError
      }
  > {
    try {
      const res = await this.ctx.port.request('plugins.linkCard', {
        pluginId,
        link,
        url,
      })
      if (this.closing) throw new PreviewError('operation_restricted')
      if (!res || res.ok !== true) {
        return {
          action: 'contributions.linkCard',
          pluginId,
          link,
          url,
          ok: false,
          error: projectViewError(res && 'error' in res ? res.error : undefined),
        }
      }
      const card = projectLinkCard(res.card)
      if (!card) {
        return {
          action: 'contributions.linkCard',
          pluginId,
          link,
          url,
          ok: false,
          error: { code: 'invalid', detail: null },
        }
      }
      return {
        action: 'contributions.linkCard',
        pluginId,
        link,
        url,
        ok: true,
        card,
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      return {
        action: 'contributions.linkCard',
        pluginId,
        link,
        url,
        ok: false,
        error: {
          code: 'request_failed',
          detail: sanitizeErrorDetail(error instanceof Error ? error.message : String(error)),
        },
      }
    }
  }

  private async loadResourcesKind(
    kind: ContributionResourceKind,
  ): Promise<{ supported: boolean; items: WireContributionResource[] }> {
    try {
      const res = await this.ctx.port.request('plugins.resources', { kind })
      const raw = Array.isArray(res?.items) ? res.items : []
      const items = raw
        .slice(0, MAX_RESOURCE_ITEMS)
        .map((entry) => projectResource(kind, entry))
        .filter((entry): entry is WireContributionResource => entry !== null)
      return { supported: true, items }
    } catch (error) {
      if (isUnsupportedRpcError(error)) {
        return { supported: false, items: [] }
      }
      throw error
    }
  }

  private async handleResources(kind: ContributionResourceKind | 'all'): Promise<{
    action: 'contributions.resources'
    kind: ContributionResourceKind | 'all'
    supported: boolean
    commands: WireContributionResource[]
    roles: WireContributionResource[]
    themes: WireContributionResource[]
    templates: WireContributionResource[]
  }> {
    const kinds = kind === 'all' ? RESOURCE_KINDS : [kind]
    const results = await Promise.all(
      kinds.map(async (k) => [k, await this.loadResourcesKind(k)] as const),
    )
    if (this.closing) throw new PreviewError('operation_restricted')
    const byKind: Record<ContributionResourceKind, WireContributionResource[]> = {
      commands: [],
      roles: [],
      themes: [],
      templates: [],
    }
    let supported = false
    for (const [k, res] of results) {
      if (res.supported) supported = true
      byKind[k] = res.items
    }
    return {
      action: 'contributions.resources',
      kind,
      supported,
      commands: byKind.commands,
      roles: byKind.roles,
      themes: byKind.themes,
      templates: byKind.templates,
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('operation_restricted')
    const req = this.parseRequest(data)
    try {
      switch (req.action) {
        case 'contributions.refs':
          return await this.handleRefs()
        case 'contributions.mentionSearch':
          return await this.handleMentionSearch(req.pluginId, req.source, req.query)
        case 'contributions.linkCard':
          return await this.handleLinkCard(req.pluginId, req.link, req.url)
        case 'contributions.resources':
          return await this.handleResources(req.kind)
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type !== 'plugins.changed') return
    const nowMs = this.now()
    const elapsed = nowMs - this.lastEmitAt
    if (elapsed >= EVENT_COALESCE_MS) {
      if (this.emitTimer !== null) {
        clearTimeout(this.emitTimer)
        this.emitTimer = null
      }
      this.lastEmitAt = nowMs
      this.ctx.emit(0, { event: 'contributions.changed', scope: 'plugins' })
    } else if (this.emitTimer === null) {
      this.emitTimer = setTimeout(() => {
        this.emitTimer = null
        if (this.closing) return
        this.lastEmitAt = this.now()
        this.ctx.emit(0, { event: 'contributions.changed', scope: 'plugins' })
      }, EVENT_COALESCE_MS - elapsed)
    }
  }

  async close(): Promise<void> {
    this.closing = true
    if (this.emitTimer !== null) {
      clearTimeout(this.emitTimer)
      this.emitTimer = null
    }
    this.lastSources.clear()
  }
}
