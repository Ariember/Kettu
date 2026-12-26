// On-demand, validated image store for the native GPUI Marketplace.
// Holds only host-verified data URLs already received from `market.community`,
// `market.communityListing`, and `plugins.list` (never fetches external URLs,
// never embeds base64 payloads inside list/overview frames, and never logs image
// payloads or private fields).
import { createHash } from 'node:crypto'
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

const PNG_MAGIC = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
const MAX_SCREENSHOTS = 8
const MAX_BATCH_ITEMS = 16
const MAX_META_IDS = 64
const MAX_BATCH_RESPONSE_BYTES = 4 * 1024 * 1024
const DEFAULT_MAX_ITEMS = 400
const DEFAULT_MAX_TOTAL_BYTES = 48 * 1024 * 1024

const GET_KEYS = new Set(['action', 'id', 'slot', 'index', 'ifNoneMatch'])
const BATCH_KEYS = new Set(['action', 'items'])
const BATCH_ITEM_KEYS = new Set(['id', 'slot', 'index', 'ifNoneMatch'])
const META_KEYS = new Set(['action', 'id', 'ids'])

export type MarketImageSlot = 'icon' | 'screenshot'
export type MarketImageMime = MarketIconType

export interface MarketImageInput {
  icon?: string | null
  screenshots?: readonly string[] | null
}

export interface MarketImageSummary {
  hasIcon: boolean
  screenshotCount: number
  revision: number
}

export interface WireMarketImageMeta {
  hasIcon: boolean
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

function isMarketImageSlot(value: unknown): value is MarketImageSlot {
  return value === 'icon' || value === 'screenshot'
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

function computeEntryBytes(entry: StoredItemImages): number {
  let total = entry.icon?.bytes ?? 0
  for (const shot of entry.screenshots) total += shot.bytes
  return total
}

function isEmptyEntry(entry: StoredItemImages): boolean {
  return entry.icon === null && entry.screenshots.length === 0
}

function toSummary(entry: StoredItemImages | undefined): MarketImageSummary {
  if (!entry) {
    return {
      hasIcon: false,
      screenshotCount: 0,
      revision: 0,
    }
  }
  return {
    hasIcon: entry.icon !== null,
    screenshotCount: entry.screenshots.length,
    revision: entry.revision,
  }
}

function toWireMeta(entry: StoredItemImages | undefined): WireMarketImageMeta {
  if (!entry) {
    return {
      hasIcon: false,
      screenshotCount: 0,
      revision: 0,
    }
  }
  return {
    hasIcon: entry.icon !== null,
    screenshotCount: entry.screenshots.length,
    revision: entry.revision,
  }
}

interface ParsedImageQuery {
  id: string
  slot: MarketImageSlot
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

  const { index, ifNoneMatch } = obj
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
  return {
    id: obj.id,
    slot: obj.slot,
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
          screenshots: [...existing.screenshots],
          totalBytes: existing.totalBytes,
          revision: existing.revision,
        }
      : {
          icon: null,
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
    item: Pick<CommunityItem, 'id' | 'icon'> | null | undefined,
  ): MarketImageSummary | null {
    if (!item) return null
    const input: MarketImageInput = {}
    if (item.icon !== undefined) input.icon = item.icon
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
          // Always allow at least the first image even if it is a large screenshot.
          // Defer subsequent items once the frame byte budget is reached.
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
      ...(query.index !== undefined ? { index: query.index } : {}),
    })

    if (!entry) return miss()

    let asset: ValidatedMarketImage | null = null
    const resolvedIndex: number | undefined = query.index

    if (query.slot === 'icon') {
      asset = entry.icon
    } else if (query.slot === 'screenshot') {
      asset = query.index !== undefined ? (entry.screenshots[query.index] ?? null) : null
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
