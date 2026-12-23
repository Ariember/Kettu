// Independent Marketplace > Bot Avatar Packs live service for GPUI --live mode.
// Handles real `avatarPacks.*`, `market.community*`, and `bots.applyPackAvatar` RPCs:
// community discovery & listing details, one-click marketplace install, local folder install
// with Tier-1 validation diagnostics, installed pack management & removal, lazy 5-state
// asset / preview asset / avatar bundle loading, and Bot avatar picker integration.
import type { HostEvent } from '@shared/agent-host'
import {
  AVATAR_PACK_MAX_IMAGE_BASE64_CHARS,
  AVATAR_PACK_STATES,
  isAvatarPackImageMime,
  isValidAvatarPackAvatarId,
  isValidAvatarPackId,
  normalizeAvatarAssetPath,
  resolveAvatarLocalizedName,
  resolveAvatarPackLocaleText,
  type AvatarPackAvatar,
  type AvatarPackImageMime,
  type AvatarPackProblem,
  type AvatarPackState,
  type InstalledAvatarPack,
  type MarketAvatarPackAsset,
  type MarketAvatarPackSample,
  type PackAvatarBundle,
} from '@shared/avatar-packs'
import { BOT_AVATAR_PALETTES, type BotAvatarPalette, type BotView } from '@shared/bots'
import {
  communityAbout,
  communityDescription,
  communityName,
  type CommunityItem,
  type CommunityListing,
} from '@shared/market-community'
import { LISTING_ID } from '@shared/market-publish'
import { portErrorCode } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_QUERY_CHARS = 100
const MAX_ID_CHARS = 64
const MAX_BOT_ID_CHARS = 128
const MAX_PATH_CHARS = 1024
const MAX_URL_CHARS = 1024
const MAX_TITLE_CHARS = 120
const MAX_DESC_CHARS = 320
const MAX_ABOUT_CHARS = 4000
const MAX_PROBLEM_MSG_CHARS = 300
const MAX_PROBLEMS = 40
const MAX_COMMUNITY_ITEMS = 120
const MAX_INSTALLED_PACKS = 120
const MAX_ASSET_CACHE = 320
const MAX_PREVIEW_CACHE = 320
const EVENT_COALESCE_MS = 300

const SHA256_RE = /^[0-9a-f]{64}$/i
const SAFE_DATA_URL_RE = /^data:(image\/(?:png|webp|svg\+xml));base64,([A-Za-z0-9+/]+={0,2})$/
const SAFE_BOT_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/
const OFFICIAL_PUBLISHER_HANDLE = 'kettu-labs'

const ACTION_KEYS: Record<string, ReadonlySet<string>> = {
  'avatars.state': new Set(['action', 'refresh', 'q']),
  'avatars.detail': new Set(['action', 'id']),
  'avatars.installMarketplace': new Set(['action', 'id']),
  'avatars.installFolder': new Set(['action', 'path']),
  'avatars.remove': new Set(['action', 'id']),
  'avatars.asset': new Set(['action', 'packId', 'path']),
  'avatars.readAvatar': new Set(['action', 'packId', 'avatarId']),
  'avatars.previewAsset': new Set(['action', 'asset']),
  'avatars.applyToBot': new Set(['action', 'botId', 'packId', 'avatarId', 'palette']),
}

const PREVIEW_ASSET_KEYS = new Set(['url', 'sha256', 'type'])

export function isMarketAvatarsAction(action: unknown): action is string {
  return typeof action === 'string' && action.startsWith('avatars.')
}

export interface WirePackAvatar {
  id: string
  name: string
  mode: 'tinted' | 'fullBleed'
  defaultPalette: BotAvatarPalette | null
  states: Partial<Record<AvatarPackState, string>>
  idlePreview: string | null
  hasRig: boolean
}

export interface WireInstalledAvatarPack {
  id: string
  name: string
  description: string
  version: string
  license: string | null
  sourceKind: 'local' | 'github' | 'marketplace'
  sourceLabel: string | null
  listingId: string | null
  handle: string | null
  slug: string | null
  official: boolean
  states: AvatarPackState[]
  modes: Array<'tinted' | 'fullBleed'>
  installedAt: number
  usedCount: number
  avatars: WirePackAvatar[]
}

export interface WireCommunityAvatarSample {
  id: string
  name: string
  mode: 'tinted' | 'fullBleed'
  palette: BotAvatarPalette | null
  states: Partial<Record<AvatarPackState, MarketAvatarPackAsset>>
  previews: Partial<Record<AvatarPackState, string>>
}

export interface WireCommunityAvatarPack {
  id: string
  handle: string
  slug: string
  name: string
  description: string
  official: boolean
  version: string | null
  installs: number | null
  updatedAt: string
  category: string | null
  count: number
  states: AvatarPackState[]
  modes: Array<'tinted' | 'fullBleed'>
  installedPackId: string | null
  sample: WireCommunityAvatarSample[]
}

export interface WireCommunityAvatarDetail {
  id: string
  state: 'listed' | 'gone'
  handle: string
  slug: string
  name: string
  description: string
  about: string | null
  official: boolean
  version: string | null
  installs: number | null
  updatedAt: string
  category: string | null
  installedPackId: string | null
  count: number
  states: AvatarPackState[]
  modes: Array<'tinted' | 'fullBleed'>
  sample: WireCommunityAvatarSample[]
}

export interface WireBotChoice {
  id: string
  name: string
  handle: string
  paused: boolean
  status: string
  avatarKind: string
  avatarPreset: string | null
  avatarPalette: BotAvatarPalette | null
  avatarPackId: string | null
  avatarId: string | null
}

export interface WireAvatarProblem {
  path: string | null
  message: string
}

export interface WireAvatarsStateResponse {
  action: 'avatars.state'
  installed: WireInstalledAvatarPack[]
  community: WireCommunityAvatarPack[]
  yours: WireCommunityAvatarPack[]
  bots: WireBotChoice[]
  cloudOff: boolean
  signedIn: boolean
  communityError: string | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertExactKeys(obj: Record<string, unknown>, action: string): void {
  const allowed = ACTION_KEYS[action]
  if (!allowed) throw new PreviewError('invalid_request')
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('invalid_request')
  }
}

function sanitizeText(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value.replace(/\0/g, '').trim()
  if (cleaned.length <= maxChars) return cleaned
  return `${cleaned.slice(0, Math.max(0, maxChars - 1))}…`
}

function sanitizeSingleLine(value: unknown, maxChars: number): string {
  return sanitizeText(typeof value === 'string' ? value.replace(/[\r\n]+/g, ' ') : '', maxChars)
}

function sanitizeDataUrl(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const match = SAFE_DATA_URL_RE.exec(value)
  if (!match) return null
  const base64 = match[2] ?? ''
  if (base64.length === 0 || base64.length > AVATAR_PACK_MAX_IMAGE_BASE64_CHARS) return null
  return value
}

function sanitizePreviewMap(
  raw: Partial<Record<AvatarPackState, string>> | undefined,
): Partial<Record<AvatarPackState, string>> {
  const out: Partial<Record<AvatarPackState, string>> = {}
  if (!raw || !isRecord(raw)) return out
  for (const st of AVATAR_PACK_STATES) {
    const clean = sanitizeDataUrl(raw[st])
    if (clean) out[st] = clean
  }
  return out
}

function sanitizeAssetRef(raw: unknown): MarketAvatarPackAsset | null {
  if (!isRecord(raw)) return null
  const url = typeof raw.url === 'string' ? raw.url.trim() : ''
  const sha256 = typeof raw.sha256 === 'string' ? raw.sha256.trim() : ''
  const type = raw.type
  if (
    url.length === 0 ||
    url.length > MAX_URL_CHARS ||
    /[\0\r\n]/.test(url) ||
    !SHA256_RE.test(sha256) ||
    !isAvatarPackImageMime(type)
  ) {
    return null
  }
  return { url, sha256: sha256.toLowerCase(), type }
}

function parsePalette(raw: unknown): BotAvatarPalette | undefined {
  if (raw === undefined || raw === null) return undefined
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const match = BOT_AVATAR_PALETTES.find((p) => p === raw)
  if (!match) throw new PreviewError('invalid_request')
  return match
}

function parseListingId(raw: unknown): string {
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const trimmed = raw.trim()
  if (trimmed.length === 0 || trimmed.length > MAX_ID_CHARS || !LISTING_ID.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parsePackId(raw: unknown): string {
  if (typeof raw !== 'string' || !isValidAvatarPackId(raw.trim())) {
    throw new PreviewError('invalid_request')
  }
  return raw.trim()
}

function parseAvatarId(raw: unknown): string {
  if (typeof raw !== 'string' || !isValidAvatarPackAvatarId(raw.trim())) {
    throw new PreviewError('invalid_request')
  }
  return raw.trim()
}

function parseBotId(raw: unknown): string {
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const trimmed = raw.trim()
  if (trimmed.length === 0 || trimmed.length > MAX_BOT_ID_CHARS || !SAFE_BOT_ID_RE.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseFolderPath(raw: unknown): string {
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const trimmed = raw.trim()
  const isPosixAbs = trimmed.startsWith('/') && !trimmed.startsWith('//')
  const isWinAbs = /^[a-z]:[\\/]/i.test(trimmed)
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_PATH_CHARS ||
    /[\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069]/u.test(trimmed) ||
    trimmed.startsWith('\\\\') ||
    trimmed.startsWith('\\??\\') ||
    (!isPosixAbs && !isWinAbs)
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseAssetPath(raw: unknown): string {
  if (typeof raw !== 'string' || raw.length > 256) throw new PreviewError('invalid_request')
  const normalized = normalizeAvatarAssetPath(raw)
  if (!normalized) throw new PreviewError('invalid_request')
  return normalized
}

function parsePreviewAssetParam(raw: unknown): MarketAvatarPackAsset {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (!PREVIEW_ASSET_KEYS.has(key)) throw new PreviewError('invalid_request')
  }
  const clean = sanitizeAssetRef(raw)
  if (!clean) throw new PreviewError('invalid_request')
  return clean
}

function classifyError(error: unknown, fallback: SafeErrorCode = 'request_failed'): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  const code = portErrorCode(error)
  if (code === 'invalid_params') return 'invalid_request'
  if (code === 'not_found') return 'not_found'
  if (code === 'auth_required' || code === 'unauthorized') return 'auth_required'
  if (code === 'conflict') return 'conflict'
  if (code === 'forbidden' || code === 'policy_denied') return 'operation_restricted'
  return toSafeErrorCode(error, fallback)
}

function setBounded<K, V>(map: Map<K, V>, key: K, value: V, limit: number): void {
  if (map.has(key)) map.delete(key)
  map.set(key, value)
  while (map.size > limit) {
    const oldest = map.keys().next().value
    if (oldest === undefined) break
    map.delete(oldest)
  }
}

function projectPackAvatar(
  av: AvatarPackAvatar,
  previews: Record<string, string> | undefined,
  locale: string,
): WirePackAvatar {
  const states: Partial<Record<AvatarPackState, string>> = {}
  for (const st of AVATAR_PACK_STATES) {
    const rel = av.states?.[st]
    if (typeof rel === 'string') {
      const norm = normalizeAvatarAssetPath(rel)
      if (norm) states[st] = norm
    }
  }
  const palette = BOT_AVATAR_PALETTES.find((p) => p === av.defaultPalette) ?? null
  return {
    id: av.id,
    name: sanitizeSingleLine(
      resolveAvatarLocalizedName(av.name, av.locales, locale),
      MAX_TITLE_CHARS,
    ),
    mode: av.mode === 'fullBleed' ? 'fullBleed' : 'tinted',
    defaultPalette: palette,
    states,
    idlePreview: sanitizeDataUrl(previews?.[av.id]),
    hasRig: Boolean(av.rig),
  }
}

function projectInstalledPack(
  pack: InstalledAvatarPack,
  usedCount: number,
  locale: string,
): WireInstalledAvatarPack {
  const localized = resolveAvatarPackLocaleText(pack, locale)
  const source = pack.source
  let sourceKind: 'local' | 'github' | 'marketplace'
  let sourceLabel: string | null
  let listingId: string | null = null
  let handle: string | null = null
  let slug: string | null = null
  let official = false

  if (source.kind === 'marketplace') {
    sourceKind = 'marketplace'
    listingId = sanitizeSingleLine(source.listingId, MAX_ID_CHARS) || null
    handle = sanitizeSingleLine(source.handle, 64) || null
    slug = sanitizeSingleLine(source.slug, 64) || null
    official = source.handle === OFFICIAL_PUBLISHER_HANDLE
    sourceLabel = handle ? `@${handle}` : null
  } else if (source.kind === 'github') {
    sourceKind = 'github'
    sourceLabel = sanitizeSingleLine(source.repo, 128) || null
  } else {
    sourceKind = 'local'
    sourceLabel = source.path ? sanitizeSingleLine(source.path, 260) : null
  }

  return {
    id: pack.id,
    name: sanitizeSingleLine(localized.name, MAX_TITLE_CHARS) || pack.id,
    description: sanitizeText(localized.description, MAX_DESC_CHARS),
    version: sanitizeSingleLine(pack.version, 64) || '1.0.0',
    license: pack.license ? sanitizeSingleLine(pack.license, 64) : null,
    sourceKind,
    sourceLabel,
    listingId,
    handle,
    slug,
    official,
    states: AVATAR_PACK_STATES.filter((st) => pack.states.includes(st)),
    modes: pack.modes.filter(
      (m): m is 'tinted' | 'fullBleed' => m === 'tinted' || m === 'fullBleed',
    ),
    installedAt:
      typeof pack.installedAt === 'number' && Number.isFinite(pack.installedAt)
        ? pack.installedAt
        : 0,
    usedCount,
    avatars: (pack.avatars ?? []).map((av) => projectPackAvatar(av, pack.previews, locale)),
  }
}

function projectCommunitySample(
  sample: MarketAvatarPackSample,
  previewsByAvatar: Record<string, Partial<Record<AvatarPackState, string>>> | undefined,
): WireCommunityAvatarSample {
  const states: Partial<Record<AvatarPackState, MarketAvatarPackAsset>> = {}
  if (sample.states && isRecord(sample.states)) {
    for (const st of AVATAR_PACK_STATES) {
      const ref = sanitizeAssetRef(sample.states[st])
      if (ref) states[st] = ref
    }
  }
  const palette = BOT_AVATAR_PALETTES.find((p) => p === sample.palette) ?? null
  return {
    id: sanitizeSingleLine(sample.id, MAX_ID_CHARS) || 'avatar',
    name: sanitizeSingleLine(sample.name, MAX_TITLE_CHARS) || sample.id,
    mode: sample.mode === 'fullBleed' ? 'fullBleed' : 'tinted',
    palette,
    states,
    previews: sanitizePreviewMap(previewsByAvatar?.[sample.id]),
  }
}

function projectCommunityItem(
  item: CommunityItem,
  installedByListing: ReadonlyMap<string, string>,
  locale: string,
): WireCommunityAvatarPack {
  const summary = item.avatarPack
  const sample = (summary?.sample ?? []).map((s) =>
    projectCommunitySample(s, item.avatarPackPreviews),
  )
  const states = summary?.states
    ? AVATAR_PACK_STATES.filter((st) => summary.states.includes(st))
    : (['idle'] as AvatarPackState[])
  const modes = summary?.modes
    ? summary.modes.filter((m): m is 'tinted' | 'fullBleed' => m === 'tinted' || m === 'fullBleed')
    : (['tinted'] as Array<'tinted' | 'fullBleed'>)
  return {
    id: item.id,
    handle: sanitizeSingleLine(item.handle, 64),
    slug: sanitizeSingleLine(item.slug, 64),
    name: sanitizeSingleLine(communityName(item, locale), MAX_TITLE_CHARS) || item.slug,
    description: sanitizeText(communityDescription(item, locale) ?? '', MAX_DESC_CHARS),
    official: Boolean(item.official),
    version: item.version ? sanitizeSingleLine(item.version, 64) : null,
    installs:
      typeof item.installs === 'number' && Number.isFinite(item.installs) ? item.installs : null,
    updatedAt: sanitizeSingleLine(item.updatedAt, 64),
    category: item.category ? sanitizeSingleLine(item.category, 64) : null,
    count: typeof summary?.count === 'number' ? summary.count : sample.length,
    states: states.length > 0 ? states : ['idle'],
    modes: modes.length > 0 ? modes : ['tinted'],
    installedPackId: installedByListing.get(item.id) ?? null,
    sample,
  }
}

function projectBotChoice(bot: BotView): WireBotChoice {
  const av = bot.avatar
  const avatarKind = av.kind
  const avatarPreset = av.kind === 'preset' ? av.preset : null
  const avatarPalette =
    av.kind === 'preset' || av.kind === 'monogram'
      ? av.palette
      : av.kind === 'pack'
        ? (av.palette ?? null)
        : null
  const avatarPackId = av.kind === 'pack' ? av.packId : null
  const avatarId = av.kind === 'pack' ? av.avatarId : null
  return {
    id: bot.id,
    name: sanitizeSingleLine(bot.name, MAX_TITLE_CHARS) || bot.handle,
    handle: sanitizeSingleLine(bot.handle, 64),
    paused: Boolean(bot.paused),
    status: sanitizeSingleLine(bot.status, 32) || 'idle',
    avatarKind,
    avatarPreset,
    avatarPalette,
    avatarPackId,
    avatarId,
  }
}

function bundleStateDataUrls(bundle: PackAvatarBundle): Partial<Record<AvatarPackState, string>> {
  const out: Partial<Record<AvatarPackState, string>> = {}
  for (const st of AVATAR_PACK_STATES) {
    const payload = bundle.files[st]
    if (!payload) continue
    const candidate = `data:${payload.mime};base64,${payload.dataBase64}`
    const clean = sanitizeDataUrl(candidate)
    if (clean) out[st] = clean
  }
  return out
}

function sanitizeProblems(raw: readonly AvatarPackProblem[] | undefined): WireAvatarProblem[] {
  if (!Array.isArray(raw)) return []
  return raw.slice(0, MAX_PROBLEMS).map((p) => ({
    path: p.path ? sanitizeSingleLine(p.path, 260) : null,
    message: sanitizeText(p.message, MAX_PROBLEM_MSG_CHARS) || 'Invalid avatar pack.',
  }))
}

export class MarketAvatars {
  private readonly ctx: ServiceContext
  private readonly settings?: LiveSettings
  private readonly assetCache = new Map<string, string>()
  private readonly assetInFlight = new Map<string, Promise<string | null>>()
  private readonly previewCache = new Map<string, string>()
  private readonly previewInFlight = new Map<string, Promise<string | null>>()
  private lastBotEmitAt = 0
  private closing = false

  constructor(ctx: ServiceContext, settings?: LiveSettings) {
    this.ctx = ctx
    this.settings = settings
  }

  private locale(): string {
    const lang = this.settings?.snapshot().general?.language
    if (typeof lang === 'string' && lang.trim().length > 0 && lang !== 'system') {
      return lang
    }
    return this.ctx.locale()
  }

  private emitChanged(reason: string, packId?: string): void {
    if (this.closing) return
    if (reason === 'bots') {
      const now = Date.now()
      if (now - this.lastBotEmitAt < EVENT_COALESCE_MS) return
      this.lastBotEmitAt = now
    }
    this.ctx.emit(0, {
      event: 'avatarsChanged',
      reason,
      ...(packId ? { packId } : {}),
    })
  }

  private evictPackAssets(packId: string): void {
    const prefix = `${packId}:`
    for (const key of Array.from(this.assetCache.keys())) {
      if (key.startsWith(prefix)) this.assetCache.delete(key)
    }
  }

  private async listInstalledRaw(): Promise<InstalledAvatarPack[]> {
    const res = await this.ctx.port.request('avatarPacks.list', undefined)
    return Array.isArray(res?.packs) ? res.packs.slice(0, MAX_INSTALLED_PACKS) : []
  }

  private async listBotsSafe(): Promise<BotView[]> {
    try {
      const res = await this.ctx.port.request('bots.list', undefined)
      return Array.isArray(res?.bots) ? res.bots : []
    } catch {
      return []
    }
  }

  private async handleState(refresh: boolean, q?: string): Promise<WireAvatarsStateResponse> {
    const locale = this.locale()
    const cloudOn = this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()

    const [installedRaw, botsRaw] = await Promise.all([
      this.listInstalledRaw(),
      this.listBotsSafe(),
    ])

    const usageByPack = new Map<string, number>()
    for (const bot of botsRaw) {
      if (bot.avatar.kind === 'pack') {
        usageByPack.set(bot.avatar.packId, (usageByPack.get(bot.avatar.packId) ?? 0) + 1)
      }
    }

    const installed = installedRaw.map((pack) =>
      projectInstalledPack(pack, usageByPack.get(pack.id) ?? 0, locale),
    )

    const installedByListing = new Map<string, string>()
    for (const pack of installedRaw) {
      if (pack.source.kind === 'marketplace' && pack.source.listingId) {
        installedByListing.set(pack.source.listingId, pack.id)
      }
    }

    let community: WireCommunityAvatarPack[] = []
    let yours: WireCommunityAvatarPack[] = []
    let signedIn = false
    let communityError: string | null = null

    if (cloudOn) {
      try {
        const dir = await this.ctx.port.request('market.community', {
          kind: 'avatar-pack',
          ...(q ? { q } : {}),
          ...(refresh ? { refresh: true } : {}),
        })
        signedIn = Boolean(dir?.signedIn)
        communityError = dir?.error ? classifyError(new Error(dir.error)) : null
        const items = Array.isArray(dir?.items) ? dir.items : []
        const own = Array.isArray(dir?.yours) ? dir.yours : []
        community = items
          .filter((item) => item.kind === 'avatar-pack')
          .slice(0, MAX_COMMUNITY_ITEMS)
          .map((item) => projectCommunityItem(item, installedByListing, locale))
        yours = own
          .filter((item) => item.kind === 'avatar-pack')
          .slice(0, MAX_COMMUNITY_ITEMS)
          .map((item) => projectCommunityItem(item, installedByListing, locale))
      } catch (error) {
        communityError = classifyError(error)
      }
    }

    return {
      action: 'avatars.state',
      installed,
      community,
      yours,
      bots: botsRaw.map(projectBotChoice),
      cloudOff: !cloudOn,
      signedIn,
      communityError,
    }
  }

  private async handleDetail(id: string): Promise<{
    action: 'avatars.detail'
    detail: WireCommunityAvatarDetail
  }> {
    if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
      throw new PreviewError('operation_restricted')
    const locale = this.locale()
    const [listingRes, installedRaw]: [CommunityListing, InstalledAvatarPack[]] = await Promise.all(
      [
        this.ctx.port.request('market.communityListing', { id }),
        this.listInstalledRaw().catch(() => []),
      ],
    )

    const installedMatch = installedRaw.find(
      (pack) => pack.source.kind === 'marketplace' && pack.source.listingId === id,
    )

    if (!listingRes || listingRes.state !== 'listed') {
      return {
        action: 'avatars.detail',
        detail: {
          id,
          state: 'gone',
          handle: '',
          slug: '',
          name: '',
          description: '',
          about: null,
          official: false,
          version: null,
          installs: null,
          updatedAt: '',
          category: null,
          installedPackId: installedMatch?.id ?? null,
          count: 0,
          states: ['idle'],
          modes: ['tinted'],
          sample: [],
        },
      }
    }

    const listing = listingRes.listing
    const summary = listing.avatarPack
    const previews = listingRes.avatarPackPreviews
    const sample = (summary?.sample ?? []).map((s) => projectCommunitySample(s, previews))
    const states = summary?.states
      ? AVATAR_PACK_STATES.filter((st) => summary.states.includes(st))
      : (['idle'] as AvatarPackState[])
    const modes = summary?.modes
      ? summary.modes.filter(
          (m): m is 'tinted' | 'fullBleed' => m === 'tinted' || m === 'fullBleed',
        )
      : (['tinted'] as Array<'tinted' | 'fullBleed'>)
    const about = communityAbout(listing, locale)

    return {
      action: 'avatars.detail',
      detail: {
        id: listing.id,
        state: 'listed',
        handle: sanitizeSingleLine(listing.handle, 64),
        slug: sanitizeSingleLine(listing.slug, 64),
        name: sanitizeSingleLine(communityName(listing, locale), MAX_TITLE_CHARS) || listing.slug,
        description: sanitizeText(communityDescription(listing, locale) ?? '', MAX_DESC_CHARS),
        about: about ? sanitizeText(about, MAX_ABOUT_CHARS) : null,
        official: Boolean(listing.official),
        version: listing.version ? sanitizeSingleLine(listing.version, 64) : null,
        installs:
          typeof listing.installs === 'number' && Number.isFinite(listing.installs)
            ? listing.installs
            : null,
        updatedAt: sanitizeSingleLine(listing.updatedAt, 64),
        category: listing.category ? sanitizeSingleLine(listing.category, 64) : null,
        installedPackId: installedMatch?.id ?? null,
        count: typeof summary?.count === 'number' ? summary.count : sample.length,
        states: states.length > 0 ? states : ['idle'],
        modes: modes.length > 0 ? modes : ['tinted'],
        sample,
      },
    }
  }

  private async handleInstallMarketplace(id: string): Promise<{
    action: 'avatars.installMarketplace'
    listingId: string
    pack: WireInstalledAvatarPack
  }> {
    if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
      throw new PreviewError('operation_restricted')
    const locale = this.locale()
    const res = await this.ctx.port.request('avatarPacks.installMarketplace', { id })
    if (!res?.pack) throw new PreviewError('request_failed')
    this.evictPackAssets(res.pack.id)
    const bots = await this.listBotsSafe()
    const usedCount = bots.filter(
      (bot) => bot.avatar.kind === 'pack' && bot.avatar.packId === res.pack.id,
    ).length
    const projected = projectInstalledPack(res.pack, usedCount, locale)
    this.emitChanged('install', projected.id)
    return {
      action: 'avatars.installMarketplace',
      listingId: id,
      pack: projected,
    }
  }

  private async handleInstallFolder(
    folderPath: string,
  ): Promise<
    | { action: 'avatars.installFolder'; ok: true; pack: WireInstalledAvatarPack }
    | { action: 'avatars.installFolder'; ok: false; problems: WireAvatarProblem[] }
  > {
    const locale = this.locale()
    const res = await this.ctx.port.request('avatarPacks.installFolder', { path: folderPath })
    if (!res) throw new PreviewError('request_failed')
    if (!res.ok) {
      return {
        action: 'avatars.installFolder',
        ok: false,
        problems: sanitizeProblems(res.problems),
      }
    }
    this.evictPackAssets(res.pack.id)
    const bots = await this.listBotsSafe()
    const usedCount = bots.filter(
      (bot) => bot.avatar.kind === 'pack' && bot.avatar.packId === res.pack.id,
    ).length
    const projected = projectInstalledPack(res.pack, usedCount, locale)
    this.emitChanged('install', projected.id)
    return {
      action: 'avatars.installFolder',
      ok: true,
      pack: projected,
    }
  }

  private async handleRemove(id: string): Promise<{ action: 'avatars.remove'; id: string }> {
    await this.ctx.port.request('avatarPacks.remove', { id })
    this.evictPackAssets(id)
    this.emitChanged('remove', id)
    return { action: 'avatars.remove', id }
  }

  private async handleAsset(
    packId: string,
    assetPath: string,
  ): Promise<{
    action: 'avatars.asset'
    packId: string
    path: string
    dataUrl: string | null
  }> {
    const cacheKey = `${packId}:${assetPath}`
    const cached = this.assetCache.get(cacheKey)
    if (cached) {
      return { action: 'avatars.asset', packId, path: assetPath, dataUrl: cached }
    }
    let task = this.assetInFlight.get(cacheKey)
    if (!task) {
      task = this.ctx.port
        .request('avatarPacks.asset', { packId, path: assetPath })
        .then((res) => {
          const clean = sanitizeDataUrl(res?.dataUrl)
          if (clean && !this.closing) {
            setBounded(this.assetCache, cacheKey, clean, MAX_ASSET_CACHE)
          }
          return clean
        })
        .finally(() => {
          this.assetInFlight.delete(cacheKey)
        })
      this.assetInFlight.set(cacheKey, task)
    }
    const dataUrl = await task
    return { action: 'avatars.asset', packId, path: assetPath, dataUrl }
  }

  private async handleReadAvatar(
    packId: string,
    avatarId: string,
  ): Promise<{
    action: 'avatars.readAvatar'
    packId: string
    avatarId: string
    bundle: PackAvatarBundle | null
    previews: Partial<Record<AvatarPackState, string>>
  }> {
    const res = await this.ctx.port.request('avatarPacks.readAvatar', { packId, avatarId })
    const bundle = res?.bundle ?? null
    return {
      action: 'avatars.readAvatar',
      packId,
      avatarId,
      bundle,
      previews: bundle ? bundleStateDataUrls(bundle) : {},
    }
  }

  private async handlePreviewAsset(asset: MarketAvatarPackAsset): Promise<{
    action: 'avatars.previewAsset'
    sha256: string
    dataUrl: string | null
  }> {
    if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
      throw new PreviewError('operation_restricted')
    const key = asset.sha256.toLowerCase()
    const cached = this.previewCache.get(key)
    if (cached) {
      return { action: 'avatars.previewAsset', sha256: key, dataUrl: cached }
    }
    let task = this.previewInFlight.get(key)
    if (!task) {
      task = this.ctx.port
        .request('avatarPacks.previewAsset', { asset })
        .then((res) => {
          const clean = sanitizeDataUrl(res?.dataUrl)
          if (clean && !this.closing) {
            setBounded(this.previewCache, key, clean, MAX_PREVIEW_CACHE)
          }
          return clean
        })
        .finally(() => {
          this.previewInFlight.delete(key)
        })
      this.previewInFlight.set(key, task)
    }
    const dataUrl = await task
    return { action: 'avatars.previewAsset', sha256: key, dataUrl }
  }

  private async handleApplyToBot(
    botId: string,
    packId: string,
    avatarId: string,
    palette?: BotAvatarPalette,
  ): Promise<{
    action: 'avatars.applyToBot'
    bot: WireBotChoice
    packId: string
    avatarId: string
  }> {
    const updated = await this.ctx.port.request('bots.applyPackAvatar', {
      botId,
      packId,
      avatarId,
      ...(palette !== undefined ? { palette } : {}),
    })
    if (!updated) throw new PreviewError('request_failed')
    this.emitChanged('apply', packId)
    return {
      action: 'avatars.applyToBot',
      bot: projectBotChoice(updated),
      packId,
      avatarId,
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || !isMarketAvatarsAction(data.action)) {
      throw new PreviewError('invalid_request')
    }
    const { action } = data
    assertExactKeys(data, action)

    try {
      switch (action) {
        case 'avatars.state': {
          if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          let q: string | undefined
          if (data.q !== undefined) {
            if (typeof data.q !== 'string' || /[\0\r\n]/.test(data.q)) {
              throw new PreviewError('invalid_request')
            }
            const trimmed = data.q.trim()
            if (trimmed.length > MAX_QUERY_CHARS) throw new PreviewError('invalid_request')
            if (trimmed.length > 0) q = trimmed
          }
          return await this.handleState(Boolean(data.refresh), q)
        }
        case 'avatars.detail':
          return await this.handleDetail(parseListingId(data.id))
        case 'avatars.installMarketplace':
          return await this.handleInstallMarketplace(parseListingId(data.id))
        case 'avatars.installFolder':
          return await this.handleInstallFolder(parseFolderPath(data.path))
        case 'avatars.remove':
          return await this.handleRemove(parsePackId(data.id))
        case 'avatars.asset':
          return await this.handleAsset(parsePackId(data.packId), parseAssetPath(data.path))
        case 'avatars.readAvatar':
          return await this.handleReadAvatar(parsePackId(data.packId), parseAvatarId(data.avatarId))
        case 'avatars.previewAsset':
          return await this.handlePreviewAsset(parsePreviewAssetParam(data.asset))
        case 'avatars.applyToBot':
          return await this.handleApplyToBot(
            parseBotId(data.botId),
            parsePackId(data.packId),
            parseAvatarId(data.avatarId),
            parsePalette(data.palette),
          )
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw new PreviewError(classifyError(error))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'bot.changed' || event.type === 'bot.removed') {
      this.emitChanged('bots')
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.assetCache.clear()
    this.assetInFlight.clear()
    this.previewCache.clear()
    this.previewInFlight.clear()
  }
}

export type AvatarMime = AvatarPackImageMime
