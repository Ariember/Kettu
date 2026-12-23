// On-demand, validated image store for the native GPUI Marketplace.
// Holds only host-verified data URLs already received from `market.community`,
// `market.communityListing`, and `plugins.list` (never fetches external URLs,
// never embeds base64 payloads inside list/overview frames, and never logs image
// payloads or private fields).
import { createHash } from 'node:crypto'
import {
  AVATAR_PACK_MAX_AVATARS,
  AVATAR_PACK_MAX_IMAGE_BYTES,
  AVATAR_PACK_STATES,
  isValidAvatarPackAvatarId,
  validateAvatarAssetBytes,
  type AvatarPackImageMime,
  type AvatarPackState,
} from '@shared/avatar-packs'
import type { CommunityItem, CommunityListing } from '@shared/market-community'
import {
  MARKET_ICON_LIMITS,
  MARKET_PREVIEW_LIMITS,
  type MarketIconType,
} from '@shared/market-publish'
import type { InstalledKettuPlugin } from '@shared/plugins'
import type { Service } from './live-services'
import { PreviewError } from './protocol'

const SAFE_ITEM_ID = /^[A-Za-z0-9._:/@-]{1,160}$/
const SAFE_ETAG = /^[0-9a-f]{16}$/
const RASTER_DATA_URL_RE = /^data:(image\/(?:png|webp|jpeg));base64,([A-Za-z0-9+/]+={0,2})$/
const AVATAR_DATA_URL_RE = /^data:(image\/(?:png|webp|svg\+xml));base64,([A-Za-z0-9+/]+={0,2})$/

const PNG_MAGIC = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
const MAX_SCREENSHOTS = 8
const MAX_BATCH_ITEMS = 16
const MAX_META_IDS = 64
const MAX_BATCH_RESPONSE_BYTES = 4 * 1024 * 1024
const DEFAULT_MAX_ITEMS = 400
const DEFAULT_MAX_TOTAL_BYTES = 48 * 1024 * 1024

const GET_KEYS = new Set(['action', 'id', 'slot', 'avatarId', 'state', 'index', 'ifNoneMatch'])
const BATCH_KEYS = new Set(['action', 'items'])
const BATCH_ITEM_KEYS = new Set(['id', 'slot', 'avatarId', 'state', 'index', 'ifNoneMatch'])
const META_KEYS = new Set(['action', 'id', 'ids'])

export type MarketImageSlot = 'icon' | 'themeImage' | 'avatar' | 'screenshot'
export type MarketImageMime = MarketIconType | AvatarPackImageMime

export interface MarketImageInput {
  icon?: string | null
  themeImage?: string | null
  avatarPackPreviews?: Record<string, Partial<Record<AvatarPackState, string>>> | null
  screenshots?: readonly string[] | null
}

export interface MarketImageSummary {
  hasIcon: boolean
  hasThemeImage: boolean
  avatarPreviewCount: number
  avatarPreviewIds: string[]
  screenshotCount: number
  revision: number
}

export interface WireMarketImageMeta {
  hasIcon: boolean
  hasThemeImage: boolean
  avatarPreviewIds: string[]
  avatarStatesById: Record<string, AvatarPackState[]>
  screenshotCount: number
  revision: number
}

export interface WireMarketImageResult {
  id: string
  slot: MarketImageSlot
  found: boolean
  notModified: boolean
  deferred?: boolean
  etag: string | null
  mime: MarketImageMime | null
  dataUrl: string | null
  bytes: number
  avatarId?: string
  state?: AvatarPackState
  index?: number
}

export interface ValidatedMarketImage {
  mime: MarketImageMime
  dataUrl: string
  bytes: number
  etag: string
}

interface StoredItemImages {
  icon: ValidatedMarketImage | null
  themeImage: ValidatedMarketImage | null
  avatars: Map<string, Map<AvatarPackState, ValidatedMarketImage>>
  screenshots: ValidatedMarketImage[]
  totalBytes: number
  revision: number
}

export interface MarketImagesOptions {
  maxItems?: number
  maxTotalBytes?: number
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertOnlyKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

export function isSafeMarketImageItemId(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    SAFE_ITEM_ID.test(value) &&
    !value.includes('..') &&
    !value.startsWith('/')
  )
}

function isAvatarPackState(value: unknown): value is AvatarPackState {
  return typeof value === 'string' && (AVATAR_PACK_STATES as readonly string[]).includes(value)
}

function isMarketImageSlot(value: unknown): value is MarketImageSlot {
  return value === 'icon' || value === 'themeImage' || value === 'avatar' || value === 'screenshot'
}

function normalizeImageAction(raw: string): 'get' | 'batch' | 'meta' | null {
  const normalized = raw.startsWith('market.') ? raw.slice('market.'.length) : raw
  if (normalized === 'images.get') return 'get'
  if (normalized === 'images.batch') return 'batch'
  if (normalized === 'images.meta') return 'meta'
  return null
}

function decodeStrictBase64(encoded: string, maxBytes: number): Buffer | null {
  if (encoded.length === 0 || encoded.length % 4 !== 0) return null
  const maxEncoded = Math.ceil(maxBytes / 3) * 4
  if (encoded.length > maxEncoded) return null
  const padding = encoded.endsWith('==') ? 2 : encoded.endsWith('=') ? 1 : 0
  const expected = (encoded.length / 4) * 3 - padding
  if (expected <= 0 || expected > maxBytes) return null
  const buf = Buffer.from(encoded, 'base64')
  if (buf.byteLength !== expected) return null
  return buf
}

function sniffRasterMime(data: Uint8Array): MarketIconType | null {
  if (data.byteLength >= 24 && PNG_MAGIC.every((byte, i) => data[i] === byte)) return 'image/png'
  if (data.byteLength >= 4 && data[0] === 0xff && data[1] === 0xd8 && data[2] === 0xff) {
    return 'image/jpeg'
  }
  if (
    data.byteLength >= 16 &&
    data[0] === 0x52 &&
    data[1] === 0x49 &&
    data[2] === 0x46 &&
    data[3] === 0x46 &&
    data[8] === 0x57 &&
    data[9] === 0x45 &&
    data[10] === 0x42 &&
    data[11] === 0x50
  ) {
    return 'image/webp'
  }
  return null
}

function contentEtag(dataUrl: string): string {
  return createHash('sha256').update(dataUrl).digest('hex').slice(0, 16)
}

/**
 * Validates a host-provided raster data URL (`image/png`, `image/webp`, or `image/jpeg`).
 * Rejects SVG, external URLs, mismatched magic bytes, and oversized payloads.
 */
export function validateRasterDataUrl(raw: unknown, maxBytes: number): ValidatedMarketImage | null {
  if (typeof raw !== 'string') return null
  const match = RASTER_DATA_URL_RE.exec(raw)
  if (!match) return null
  const mime = match[1] as MarketIconType
  const encoded = match[2]!
  const bytes = decodeStrictBase64(encoded, maxBytes)
  if (!bytes) return null
  if (sniffRasterMime(bytes) !== mime) return null
  return {
    mime,
    dataUrl: raw,
    bytes: bytes.byteLength,
    etag: contentEtag(raw),
  }
}

/**
 * Validates a host-provided avatar pack preview data URL (`image/png`, `image/webp`, or
 * sanitized `image/svg+xml`). Rejects scripts/external references in SVG and external URLs.
 */
export function validateAvatarPreviewDataUrl(raw: unknown): ValidatedMarketImage | null {
  if (typeof raw !== 'string') return null
  const match = AVATAR_DATA_URL_RE.exec(raw)
  if (!match) return null
  const mime = match[1] as AvatarPackImageMime
  const encoded = match[2]!
  const bytes = decodeStrictBase64(encoded, AVATAR_PACK_MAX_IMAGE_BYTES)
  if (!bytes) return null
  if (mime === 'image/svg+xml') {
    if (!validateAvatarAssetBytes(bytes, 'image/svg+xml').ok) return null
  } else if (sniffRasterMime(bytes) !== mime) {
    return null
  }
  return {
    mime,
    dataUrl: raw,
    bytes: bytes.byteLength,
    etag: contentEtag(raw),
  }
}

function sameAsset(a: ValidatedMarketImage | null, b: ValidatedMarketImage | null): boolean {
  if (a === null && b === null) return true
  if (a === null || b === null) return false
  return a.etag === b.etag && a.mime === b.mime
}

function sameScreenshots(
  a: readonly ValidatedMarketImage[],
  b: readonly ValidatedMarketImage[],
): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i]!.etag !== b[i]!.etag || a[i]!.mime !== b[i]!.mime) return false
  }
  return true
}

function sameAvatars(
  a: ReadonlyMap<string, ReadonlyMap<AvatarPackState, ValidatedMarketImage>>,
  b: ReadonlyMap<string, ReadonlyMap<AvatarPackState, ValidatedMarketImage>>,
): boolean {
  if (a.size !== b.size) return false
  for (const [avatarId, statesA] of a) {
    const statesB = b.get(avatarId)
    if (!statesB || statesA.size !== statesB.size) return false
    for (const [state, imgA] of statesA) {
      const imgB = statesB.get(state)
      if (!imgB || imgA.etag !== imgB.etag || imgA.mime !== imgB.mime) return false
    }
  }
  return true
}

function computeEntryBytes(entry: StoredItemImages): number {
  let total = (entry.icon?.bytes ?? 0) + (entry.themeImage?.bytes ?? 0)
  for (const shot of entry.screenshots) total += shot.bytes
  for (const states of entry.avatars.values()) {
    for (const asset of states.values()) total += asset.bytes
  }
  return total
}

function isEmptyEntry(entry: StoredItemImages): boolean {
  return (
    entry.icon === null &&
    entry.themeImage === null &&
    entry.screenshots.length === 0 &&
    entry.avatars.size === 0
  )
}

function toSummary(entry: StoredItemImages | undefined): MarketImageSummary {
  if (!entry) {
    return {
      hasIcon: false,
      hasThemeImage: false,
      avatarPreviewCount: 0,
      avatarPreviewIds: [],
      screenshotCount: 0,
      revision: 0,
    }
  }
  const avatarPreviewIds = Array.from(entry.avatars.keys())
  return {
    hasIcon: entry.icon !== null,
    hasThemeImage: entry.themeImage !== null,
    avatarPreviewCount: avatarPreviewIds.length,
    avatarPreviewIds,
    screenshotCount: entry.screenshots.length,
    revision: entry.revision,
  }
}

function toWireMeta(entry: StoredItemImages | undefined): WireMarketImageMeta {
  if (!entry) {
    return {
      hasIcon: false,
      hasThemeImage: false,
      avatarPreviewIds: [],
      avatarStatesById: {},
      screenshotCount: 0,
      revision: 0,
    }
  }
  const avatarPreviewIds: string[] = []
  const avatarStatesById: Record<string, AvatarPackState[]> = {}
  for (const [avatarId, states] of entry.avatars) {
    avatarPreviewIds.push(avatarId)
    avatarStatesById[avatarId] = Array.from(states.keys())
  }
  return {
    hasIcon: entry.icon !== null,
    hasThemeImage: entry.themeImage !== null,
    avatarPreviewIds,
    avatarStatesById,
    screenshotCount: entry.screenshots.length,
    revision: entry.revision,
  }
}

interface ParsedImageQuery {
  id: string
  slot: MarketImageSlot
  avatarId?: string
  state?: AvatarPackState
  index?: number
  ifNoneMatch?: string
}

function parseImageQuery(
  obj: Record<string, unknown>,
  allowedKeys: ReadonlySet<string>,
): ParsedImageQuery {
  assertOnlyKeys(obj, allowedKeys)
  if (!isSafeMarketImageItemId(obj.id)) throw new PreviewError('invalid_request')
  if (!isMarketImageSlot(obj.slot)) throw new PreviewError('invalid_request')

  const { avatarId, state, index, ifNoneMatch } = obj
  if (avatarId !== undefined && !isValidAvatarPackAvatarId(avatarId)) {
    throw new PreviewError('invalid_request')
  }
  if (state !== undefined && !isAvatarPackState(state)) {
    throw new PreviewError('invalid_request')
  }
  if (
    index !== undefined &&
    (typeof index !== 'number' ||
      !Number.isSafeInteger(index) ||
      index < 0 ||
      index >= MAX_SCREENSHOTS)
  ) {
    throw new PreviewError('invalid_request')
  }
  if (
    ifNoneMatch !== undefined &&
    (typeof ifNoneMatch !== 'string' || !SAFE_ETAG.test(ifNoneMatch))
  ) {
    throw new PreviewError('invalid_request')
  }
  if (obj.slot === 'screenshot' && index === undefined) {
    throw new PreviewError('invalid_request')
  }
  if (obj.slot !== 'screenshot' && index !== undefined) {
    throw new PreviewError('invalid_request')
  }
  if (obj.slot !== 'avatar' && (avatarId !== undefined || state !== undefined)) {
    throw new PreviewError('invalid_request')
  }

  return {
    id: obj.id,
    slot: obj.slot,
    ...(avatarId !== undefined ? { avatarId } : {}),
    ...(state !== undefined ? { state } : {}),
    ...(index !== undefined ? { index } : {}),
    ...(ifNoneMatch !== undefined ? { ifNoneMatch } : {}),
  }
}

export class MarketImages implements Required<Service> {
  private readonly entries = new Map<string, StoredItemImages>()
  private readonly maxItems: number
  private readonly maxTotalBytes: number
  private totalBytes = 0
  private closing = false

  constructor(options: MarketImagesOptions = {}) {
    this.maxItems = Math.max(1, Math.floor(options.maxItems ?? DEFAULT_MAX_ITEMS))
    this.maxTotalBytes = Math.max(
      MARKET_ICON_LIMITS.bytes,
      Math.floor(options.maxTotalBytes ?? DEFAULT_MAX_TOTAL_BYTES),
    )
  }

  /**
   * Records host-verified image data URLs for a marketplace item (community item, installed plugin,
   * or community listing). Fields omitted (`undefined`) preserve existing cached slots; explicit
   * `null` clears that slot. Invalid or external URLs are silently ignored without logging.
   */
  record(id: string, item: MarketImageInput | null | undefined): MarketImageSummary | null {
    if (this.closing || !isSafeMarketImageItemId(id) || !item || typeof item !== 'object') {
      return null
    }
    const existing = this.entries.get(id)
    const next: StoredItemImages = existing
      ? {
          icon: existing.icon,
          themeImage: existing.themeImage,
          avatars: new Map(existing.avatars),
          screenshots: [...existing.screenshots],
          totalBytes: existing.totalBytes,
          revision: existing.revision,
        }
      : {
          icon: null,
          themeImage: null,
          avatars: new Map(),
          screenshots: [],
          totalBytes: 0,
          revision: 0,
        }

    let changed = false

    if (item.icon !== undefined) {
      const validated =
        item.icon === null ? null : validateRasterDataUrl(item.icon, MARKET_ICON_LIMITS.bytes)
      if (!sameAsset(next.icon, validated)) {
        next.icon = validated
        changed = true
      }
    }

    if (item.themeImage !== undefined) {
      const validated =
        item.themeImage === null
          ? null
          : validateRasterDataUrl(item.themeImage, MARKET_PREVIEW_LIMITS.bytes)
      if (!sameAsset(next.themeImage, validated)) {
        next.themeImage = validated
        changed = true
      }
    }

    if (item.avatarPackPreviews !== undefined) {
      const parsedAvatars = new Map<string, Map<AvatarPackState, ValidatedMarketImage>>()
      if (isRecord(item.avatarPackPreviews)) {
        for (const [avatarId, rawStates] of Object.entries(item.avatarPackPreviews)) {
          if (parsedAvatars.size >= AVATAR_PACK_MAX_AVATARS) break
          if (!isValidAvatarPackAvatarId(avatarId) || !isRecord(rawStates)) continue
          const stateMap = new Map<AvatarPackState, ValidatedMarketImage>()
          for (const state of AVATAR_PACK_STATES) {
            const rawUrl = rawStates[state]
            if (rawUrl === undefined) continue
            const validated = validateAvatarPreviewDataUrl(rawUrl)
            if (validated) stateMap.set(state, validated)
          }
          if (stateMap.size > 0) parsedAvatars.set(avatarId, stateMap)
        }
      }
      if (!sameAvatars(next.avatars, parsedAvatars)) {
        next.avatars = parsedAvatars
        changed = true
      }
    }

    if (item.screenshots !== undefined) {
      const parsedShots: ValidatedMarketImage[] = []
      if (Array.isArray(item.screenshots)) {
        for (const rawShot of item.screenshots.slice(0, MAX_SCREENSHOTS)) {
          const validated = validateRasterDataUrl(rawShot, MARKET_PREVIEW_LIMITS.bytes)
          if (validated) parsedShots.push(validated)
        }
      }
      if (!sameScreenshots(next.screenshots, parsedShots)) {
        next.screenshots = parsedShots
        changed = true
      }
    }

    if (isEmptyEntry(next)) {
      if (existing) this.deleteEntry(id)
      return toSummary(undefined)
    }

    const oldBytes = existing?.totalBytes ?? 0
    next.totalBytes = computeEntryBytes(next)
    if (changed || !existing) {
      next.revision = (existing?.revision ?? 0) + 1
    }

    // Refresh LRU order.
    if (existing) this.entries.delete(id)
    this.entries.set(id, next)
    this.totalBytes = Math.max(0, this.totalBytes - oldBytes) + next.totalBytes
    this.evictIfNeeded(id)
    return toSummary(next)
  }

  /** Convenience wrapper for `CommunityItem` records returned by `market.community`. */
  recordCommunityItem(
    item:
      Pick<CommunityItem, 'id' | 'icon' | 'themeImage' | 'avatarPackPreviews'> | null | undefined,
  ): MarketImageSummary | null {
    if (!item) return null
    const input: MarketImageInput = {}
    if (item.icon !== undefined) input.icon = item.icon
    if (item.themeImage !== undefined) input.themeImage = item.themeImage
    if (item.avatarPackPreviews !== undefined) input.avatarPackPreviews = item.avatarPackPreviews
    return this.record(item.id, input)
  }

  /** Convenience wrapper for `InstalledKettuPlugin` records returned by `plugins.list`. */
  recordInstalledPlugin(
    plugin: Pick<InstalledKettuPlugin, 'id' | 'contents'> | null | undefined,
  ): MarketImageSummary | null {
    if (!plugin?.contents) return null
    return this.record(plugin.id, { icon: plugin.contents.icon ?? null })
  }

  /** Convenience wrapper for `CommunityListing` detail responses returned by `market.communityListing`. */
  recordCommunityListing(
    id: string,
    listing: CommunityListing | null | undefined,
  ): MarketImageSummary | null {
    if (!listing || listing.state !== 'listed') {
      this.forget(id)
      return null
    }
    const input: MarketImageInput = {}
    if (listing.icon !== undefined) input.icon = listing.icon
    if (listing.themeImage !== undefined) input.themeImage = listing.themeImage
    if (listing.avatarPackPreviews !== undefined) {
      input.avatarPackPreviews = listing.avatarPackPreviews
    }
    if (listing.screenshots !== undefined) input.screenshots = listing.screenshots
    return this.record(id, input)
  }

  summary(id: string): MarketImageSummary {
    if (!isSafeMarketImageItemId(id)) return toSummary(undefined)
    return toSummary(this.entries.get(id))
  }

  forget(id: string): void {
    if (!isSafeMarketImageItemId(id)) return
    this.deleteEntry(id)
  }

  clear(): void {
    this.entries.clear()
    this.totalBytes = 0
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const rawAction = data.action
    const kind = normalizeImageAction(rawAction)
    if (!kind) throw new PreviewError('invalid_request')

    if (kind === 'get') {
      const query = parseImageQuery(data, GET_KEYS)
      const result = this.lookup(query)
      return { action: rawAction, ...result }
    }

    if (kind === 'batch') {
      assertOnlyKeys(data, BATCH_KEYS)
      if (
        !Array.isArray(data.items) ||
        data.items.length === 0 ||
        data.items.length > MAX_BATCH_ITEMS
      ) {
        throw new PreviewError('invalid_request')
      }
      const queries: ParsedImageQuery[] = data.items.map((item) => {
        if (!isRecord(item)) throw new PreviewError('invalid_request')
        return parseImageQuery(item, BATCH_ITEM_KEYS)
      })
      let budgetUsed = 0
      const results: WireMarketImageResult[] = []
      for (const query of queries) {
        const res = this.lookup(query)
        if (res.found && !res.notModified && res.dataUrl !== null) {
          // Always allow at least the first image even if it is a large theme preview;
          // defer subsequent items once the frame byte budget is reached.
          if (budgetUsed > 0 && budgetUsed + res.bytes > MAX_BATCH_RESPONSE_BYTES) {
            results.push({
              id: res.id,
              slot: res.slot,
              found: true,
              notModified: false,
              deferred: true,
              etag: res.etag,
              mime: res.mime,
              dataUrl: null,
              bytes: res.bytes,
              ...(res.avatarId !== undefined ? { avatarId: res.avatarId } : {}),
              ...(res.state !== undefined ? { state: res.state } : {}),
              ...(res.index !== undefined ? { index: res.index } : {}),
            })
            continue
          }
          budgetUsed += res.bytes
        }
        results.push(res)
      }
      return { action: rawAction, results }
    }

    // kind === 'meta'
    assertOnlyKeys(data, META_KEYS)
    if (data.id !== undefined && data.ids !== undefined) {
      throw new PreviewError('invalid_request')
    }
    if (data.id !== undefined) {
      if (!isSafeMarketImageItemId(data.id)) throw new PreviewError('invalid_request')
      return {
        action: rawAction,
        id: data.id,
        meta: toWireMeta(this.entries.get(data.id)),
      }
    }
    if (Array.isArray(data.ids) && data.ids.length <= MAX_META_IDS) {
      const metas: Record<string, WireMarketImageMeta> = {}
      for (const rawId of data.ids) {
        if (!isSafeMarketImageItemId(rawId)) throw new PreviewError('invalid_request')
        metas[rawId] = toWireMeta(this.entries.get(rawId))
      }
      return { action: rawAction, metas }
    }
    throw new PreviewError('invalid_request')
  }

  receive(): void {
    // Images are recorded directly from validated list/detail responses;
    // keep cached visuals intact across background events to avoid flicker.
  }

  async close(): Promise<void> {
    this.closing = true
    this.clear()
  }

  private lookup(query: ParsedImageQuery): WireMarketImageResult {
    const entry = this.entries.get(query.id)
    if (entry) {
      // Touch LRU position on read.
      this.entries.delete(query.id)
      this.entries.set(query.id, entry)
    }

    const miss = (): WireMarketImageResult => ({
      id: query.id,
      slot: query.slot,
      found: false,
      notModified: false,
      etag: null,
      mime: null,
      dataUrl: null,
      bytes: 0,
      ...(query.avatarId !== undefined ? { avatarId: query.avatarId } : {}),
      ...(query.state !== undefined ? { state: query.state } : {}),
      ...(query.index !== undefined ? { index: query.index } : {}),
    })

    if (!entry) return miss()

    let asset: ValidatedMarketImage | null = null
    let resolvedAvatarId: string | undefined = query.avatarId
    let resolvedState: AvatarPackState | undefined = query.state
    const resolvedIndex: number | undefined = query.index

    if (query.slot === 'icon') {
      asset = entry.icon
    } else if (query.slot === 'themeImage') {
      asset = entry.themeImage
    } else if (query.slot === 'screenshot') {
      asset = query.index !== undefined ? (entry.screenshots[query.index] ?? null) : null
    } else {
      // slot === 'avatar'
      const targetAvatarId = query.avatarId ?? entry.avatars.keys().next().value
      if (targetAvatarId) {
        const states = entry.avatars.get(targetAvatarId)
        if (states && states.size > 0) {
          const wantedState = query.state ?? 'idle'
          if (states.has(wantedState)) {
            asset = states.get(wantedState) ?? null
            resolvedAvatarId = targetAvatarId
            resolvedState = wantedState
          } else if (states.has('idle')) {
            asset = states.get('idle') ?? null
            resolvedAvatarId = targetAvatarId
            resolvedState = 'idle'
          } else {
            const first = states.entries().next().value
            if (first) {
              resolvedAvatarId = targetAvatarId
              resolvedState = first[0]
              asset = first[1]
            }
          }
        }
      }
    }

    if (!asset) return miss()

    const notModified = query.ifNoneMatch !== undefined && query.ifNoneMatch === asset.etag
    return {
      id: query.id,
      slot: query.slot,
      found: true,
      notModified,
      etag: asset.etag,
      mime: asset.mime,
      dataUrl: notModified ? null : asset.dataUrl,
      bytes: asset.bytes,
      ...(resolvedAvatarId !== undefined ? { avatarId: resolvedAvatarId } : {}),
      ...(resolvedState !== undefined ? { state: resolvedState } : {}),
      ...(resolvedIndex !== undefined ? { index: resolvedIndex } : {}),
    }
  }

  private deleteEntry(id: string): void {
    const existing = this.entries.get(id)
    if (!existing) return
    this.entries.delete(id)
    this.totalBytes = Math.max(0, this.totalBytes - existing.totalBytes)
  }

  private evictIfNeeded(keepId: string): void {
    while (
      this.entries.size > 1 &&
      (this.entries.size > this.maxItems || this.totalBytes > this.maxTotalBytes)
    ) {
      let oldest: string | undefined
      for (const candidate of this.entries.keys()) {
        if (candidate !== keepId) {
          oldest = candidate
          break
        }
      }
      if (!oldest) break
      this.deleteEntry(oldest)
    }
  }
}
