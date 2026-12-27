// Bounded, lazy image projection and on-demand media loading for chat history
// (user image attachments, carried images, tool/imageGeneration outputs, and Markdown images).
import { constants as fsConstants } from 'node:fs'
import { open, realpath } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import type { HostToMain } from '@shared/host-control'
import {
  isMediaType,
  mediaKindOfName,
  mediaUrlToken,
  type MediaGrant,
  type MediaGrantRecord,
  type MediaImageType,
  type MediaKind,
} from '@shared/media'
import {
  diffPathOf,
  isToolContentDigest,
  toolContentItems,
  type ThreadEntry,
  type ToolEntry,
} from '@shared/thread'
import { imageType } from '../../../src/agent-host/media'
import type { HostRequester } from './replica'

export const MAX_THREAD_IMAGE_BYTES = 10 * 1024 * 1024
export const MAX_THREAD_IMAGE_DIMENSION = 8_192
export const MAX_THREAD_IMAGE_PIXELS = 32_000_000
export const MAX_THUMB_DATA_URL_CHARS = 32_768
export const MAX_MESSAGE_IMAGES = 24
export const MAX_MEDIA_PATH_CHARS = 4_096
const MAX_ENTRY_ID_CHARS = 128
const MAX_ENTRY_IMAGE_INDEX = 1_024
const MAX_GRANT_CACHE = 512
const REMOTE_MEDIA_CHUNK_BYTES = 512 * 1024
const REMOTE_MEDIA_MAX_CHUNKS = 32

const SHA256_HEX = /^[0-9a-f]{64}$/
const THUMB_DATA_URL = /^data:image\/(?:png|jpeg|gif|webp);base64,[A-Za-z0-9+/=]+$/i
const CODEX_IMAGE_TITLES = ['Generate image', '生成图片']
const IMAGE_GENERATION_TITLES = new Set(CODEX_IMAGE_TITLES.map((title) => title.toLowerCase()))
const IMAGE_GENERATION_RE =
  /(?:^|[\s:·/_-])(image[_-]?generation|generate[_-]?image)(?:$|[\s:·/_-])/i
const DRIVE_ABS = /^[a-z]:(?:\/|$)/i
const ROOTED_DRIVE_ABS = /^\/[a-z]:(?:\/|$)/i
const FILE_URI = /^file:/i
const HOME_REL = /^~(?:[\\/]|$)/

const SUPPORTED_RASTER_MIMES: ReadonlySet<string> = new Set<MediaImageType>([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/bmp',
  'image/x-icon',
])

export type WireImageSource =
  | { kind: 'blob'; hash: string }
  | { kind: 'file'; path: string }
  | { kind: 'entry'; entry: string; index: number }
  | { kind: 'thumb' }

export interface WireThreadImage {
  source: WireImageSource
  name?: string
  mimeType?: string
  size?: number
  thumb?: string
  animated?: true
}

export type WireThreadMediaResult =
  | {
      status: 'ready'
      mimeType: string
      size: number
      width?: number
      height?: number
      base64: string
    }
  | {
      status: 'not_found' | 'forbidden' | 'not_media' | 'too_large' | 'failed'
      size?: number
    }

function hasInvalidChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
    if (code >= 0xd800 && code <= 0xdfff) {
      if (
        code <= 0xdbff &&
        i + 1 < value.length &&
        value.charCodeAt(i + 1) >= 0xdc00 &&
        value.charCodeAt(i + 1) <= 0xdfff
      ) {
        i++
        continue
      }
      return true
    }
  }
  return false
}

function cleanName(raw: string | null | undefined): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim()
  if (!trimmed || hasInvalidChars(trimmed)) return undefined
  return trimmed.slice(0, 256)
}

function cleanMime(raw: string | null | undefined): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim().toLowerCase()
  return isMediaType(trimmed) ? trimmed : undefined
}

function cleanThumb(raw: string | null | undefined): string | undefined {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_THUMB_DATA_URL_CHARS) {
    return undefined
  }
  return THUMB_DATA_URL.test(raw) ? raw : undefined
}

function cleanSize(raw: unknown): number | undefined {
  return typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0 ? raw : undefined
}

function fileBasename(rawPath: string): string | undefined {
  const withoutSuffix = rawPath
    .trim()
    .split(/[?#]/, 1)[0]!
    .replace(/[\\/]+$/, '')
  const tail = withoutSuffix.split(/[\\/]/).pop() ?? ''
  return cleanName(tail)
}

function collapseSegments(segments: readonly string[], rooted: boolean): string[] {
  const stack: string[] = []
  for (const segment of segments) {
    if (segment === '' || segment === '.') continue
    if (segment === '..') {
      if (stack.length > 0 && stack[stack.length - 1] !== '..') stack.pop()
      else if (!rooted) stack.push('..')
    } else {
      stack.push(segment)
    }
  }
  return stack
}

function normalizePathKey(rawPath: string, projectPath: string | null): string {
  let value = rawPath.trim()
  if (!value) return ''
  if (FILE_URI.test(value)) {
    try {
      value = fileURLToPath(value)
    } catch {
      // Keep raw string if malformed file URI.
    }
  }
  let slashed = value.replace(/\\/g, '/')
  if (ROOTED_DRIVE_ABS.test(slashed)) slashed = slashed.slice(1)
  if (DRIVE_ABS.test(slashed)) {
    const drive = slashed.slice(0, 2).toLowerCase()
    const rest = collapseSegments(slashed.slice(2).split('/'), true)
    return `${drive}/${rest.join('/')}`.toLowerCase()
  }
  if (slashed.startsWith('//')) {
    const parts = slashed.replace(/^\/+/, '').split('/')
    const host = (parts[0] ?? '').toLowerCase()
    const share = (parts[1] ?? '').toLowerCase()
    const rest = collapseSegments(parts.slice(2), true)
    return `//${host}/${share}${rest.length ? `/${rest.join('/')}` : ''}`.toLowerCase()
  }
  if (slashed.startsWith('/')) {
    return `/${collapseSegments(slashed.slice(1).split('/'), true).join('/')}`
  }
  if (HOME_REL.test(slashed)) {
    const rest = collapseSegments(slashed.slice(1).split('/'), false)
    return rest.length > 0 ? `~/${rest.join('/')}` : '~'
  }
  if (projectPath) {
    const rootSlashed = projectPath.trim().replace(/\\/g, '/')
    if (DRIVE_ABS.test(rootSlashed)) {
      const drive = rootSlashed.slice(0, 2).toLowerCase()
      const merged = collapseSegments(
        [...rootSlashed.slice(2).split('/'), ...slashed.split('/')],
        true,
      )
      return `${drive}/${merged.join('/')}`.toLowerCase()
    }
    if (rootSlashed.startsWith('/')) {
      const merged = collapseSegments(
        [...rootSlashed.slice(1).split('/'), ...slashed.split('/')],
        true,
      )
      return `/${merged.join('/')}`
    }
  }
  return collapseSegments(slashed.split('/'), false).join('/')
}

/** Whether a tool entry is a completed image-generation call whose outputs surface inline. */
export function isCompletedImageGenerationTool(entry: ThreadEntry | undefined): entry is ToolEntry {
  if (!entry || entry.kind !== 'tool' || entry.status !== 'completed') return false
  if (entry.toolKind !== 'other') return false
  const title = entry.title.trim()
  if (!title) return false
  return IMAGE_GENERATION_TITLES.has(title.toLowerCase()) || IMAGE_GENERATION_RE.test(title)
}

export type WireDrawing = 'drawing' | 'failed' | 'refused' | 'timeout' | 'connection' | 'quota'

/** Without an actual picture, only accept the exact shape of Codex's imageGeneration event. */
export function projectDrawing(entry: ToolEntry): WireDrawing | undefined {
  if (
    entry.toolKind !== 'other' ||
    (entry.status !== 'in_progress' && entry.status !== 'failed') ||
    !CODEX_IMAGE_TITLES.includes(entry.title) ||
    entry.permission !== null ||
    entry.permissionResult !== null ||
    entry.elicitation !== undefined ||
    entry.question !== undefined ||
    entry.rawInput !== undefined ||
    entry.structured !== undefined ||
    entry.subtask !== undefined ||
    entry.locations.length > 0
  ) {
    return undefined
  }
  const items = toolContentItems(entry)
  if (entry.status === 'in_progress') return items.length === 0 ? 'drawing' : undefined
  const [failure] = items
  if (!failure) return 'failed'
  if (items.length !== 1 || isToolContentDigest(failure) || failure.type !== 'markdown') {
    return undefined
  }
  // Only send a reason category. A service error may echo the prompt or a private URL.
  const reason = failure.markdown
  if (/^(?:Image generation usage limit reached|图片生成额度已用完)(?:\s|$)/i.test(reason)) {
    return 'quota'
  }
  if (/safety system|content[ _-]?(policy|filter)|moderation/i.test(reason)) return 'refused'
  if (/\b(ETIMEDOUT|time[ -]?out|timed out|deadline exceeded)\b/i.test(reason)) return 'timeout'
  if (
    /\b(EOF|broken pipe|ECONN[A-Z]+|ENOTFOUND|EAI_AGAIN|E(NET|HOST)UNREACH|socket hang up|no such host|network is unreachable|fetch failed)\b/i.test(
      reason,
    ) ||
    /\bconnection (was )?(reset|refused|closed|aborted)\b/i.test(reason)
  ) {
    return 'connection'
  }
  return 'failed'
}

/**
 * Projects bounded image references carried or attached on a user entry.
 * Never embeds full-resolution base64 in the main thread frame.
 */
export function projectUserImages(
  entry: Extract<ThreadEntry, { kind: 'user' }>,
): WireThreadImage[] {
  const images: WireThreadImage[] = []
  for (let index = 0; index < entry.content.length; index++) {
    if (images.length >= MAX_MESSAGE_IMAGES) break
    const item = entry.content[index]!
    if (item.type !== 'ref') continue
    if (item.ref.kind === 'attachment') {
      const att = item.ref.attachment
      if (att.type !== 'image') continue
      const thumb = cleanThumb(att.thumb)
      const blob = typeof att.blob === 'string' && SHA256_HEX.test(att.blob) ? att.blob : null
      const uri =
        typeof att.uri === 'string' &&
        att.uri.trim().length > 0 &&
        att.uri.trim().length <= MAX_MEDIA_PATH_CHARS &&
        !hasInvalidChars(att.uri.trim())
          ? att.uri.trim()
          : null
      const source: WireImageSource | null = blob
        ? { kind: 'blob', hash: blob }
        : uri
          ? { kind: 'file', path: uri }
          : thumb
            ? { kind: 'thumb' }
            : null
      if (!source) continue
      const name = cleanName(att.name)
      const mimeType = cleanMime(att.mimeType)
      const size = cleanSize(att.size)
      images.push({
        source,
        ...(name !== undefined ? { name } : {}),
        ...(mimeType !== undefined ? { mimeType } : {}),
        ...(size !== undefined ? { size } : {}),
        ...(thumb !== undefined ? { thumb } : {}),
        ...(att.animated === true ? { animated: true as const } : {}),
      })
    } else if (item.ref.kind === 'image') {
      const mimeType = cleanMime(item.ref.mimeType)
      if ('blob' in item.ref && SHA256_HEX.test(item.ref.blob)) {
        images.push({
          source: { kind: 'blob', hash: item.ref.blob },
          ...(mimeType !== undefined ? { mimeType } : {}),
        })
      } else if (
        'data' in item.ref &&
        typeof item.ref.data === 'string' &&
        item.ref.data.length > 0
      ) {
        images.push({
          source: { kind: 'entry', entry: entry.id, index },
          ...(mimeType !== undefined ? { mimeType } : {}),
        })
      }
    }
  }
  return images
}

/**
 * Projects bounded image references from a tool call (carried refs, else diff/location image files)
 * matching upstream `entryPictures` and `toolMedia`.
 */
export function projectToolImages(
  entry: ToolEntry,
  projectPath: string | null,
): { images: WireThreadImage[]; generatedImages: boolean } {
  const images: WireThreadImage[] = []
  const items = toolContentItems(entry)
  for (let index = 0; index < items.length; index++) {
    if (images.length >= MAX_MESSAGE_IMAGES) break
    const item = items[index]!
    if (isToolContentDigest(item) || item.type !== 'ref' || item.ref.kind !== 'image') continue
    const mimeType = cleanMime(item.ref.mimeType)
    if ('blob' in item.ref && SHA256_HEX.test(item.ref.blob)) {
      images.push({
        source: { kind: 'blob', hash: item.ref.blob },
        ...(mimeType !== undefined ? { mimeType } : {}),
      })
    } else if (
      'data' in item.ref &&
      typeof item.ref.data === 'string' &&
      item.ref.data.length > 0
    ) {
      images.push({
        source: { kind: 'entry', entry: entry.id, index },
        ...(mimeType !== undefined ? { mimeType } : {}),
      })
    }
  }

  // Upstream rule: a call carrying inline/blob images shows those alone; deletions show none.
  if (images.length === 0 && entry.toolKind !== 'delete') {
    const rawPaths: string[] = []
    for (const item of items) {
      const p = diffPathOf(item)
      if (p !== null && mediaKindOfName(p) === 'image') rawPaths.push(p)
    }
    for (const loc of entry.locations) {
      if (mediaKindOfName(loc.path) === 'image') rawPaths.push(loc.path)
    }
    const seen = new Set<string>()
    for (const rawPath of rawPaths) {
      if (images.length >= MAX_MESSAGE_IMAGES) break
      const trimmed = rawPath.trim()
      if (!trimmed || trimmed.length > MAX_MEDIA_PATH_CHARS || hasInvalidChars(trimmed)) continue
      const key = normalizePathKey(trimmed, projectPath)
      if (!key || seen.has(key)) continue
      seen.add(key)
      const name = fileBasename(trimmed)
      images.push({
        source: { kind: 'file', path: trimmed },
        ...(name !== undefined ? { name } : {}),
      })
    }
  }

  const generatedImages = images.length > 0 && isCompletedImageGenerationTool(entry)
  return { images, generatedImages }
}

/** Validates a wire `threadmedia` source payload sent from the native GPUI client. */
export function parseWireImageSource(raw: unknown): WireImageSource | null {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return null
  const record = raw as Record<string, unknown>
  switch (record.kind) {
    case 'blob': {
      if (Object.keys(record).some((k) => k !== 'kind' && k !== 'hash')) return null
      if (typeof record.hash !== 'string' || !SHA256_HEX.test(record.hash)) return null
      return { kind: 'blob', hash: record.hash }
    }
    case 'file': {
      if (Object.keys(record).some((k) => k !== 'kind' && k !== 'path')) return null
      if (
        typeof record.path !== 'string' ||
        record.path.trim().length === 0 ||
        record.path.length > MAX_MEDIA_PATH_CHARS ||
        hasInvalidChars(record.path)
      ) {
        return null
      }
      return { kind: 'file', path: record.path.trim() }
    }
    case 'entry': {
      if (Object.keys(record).some((k) => k !== 'kind' && k !== 'entry' && k !== 'index')) {
        return null
      }
      if (
        typeof record.entry !== 'string' ||
        record.entry.length === 0 ||
        record.entry.length > MAX_ENTRY_ID_CHARS ||
        hasInvalidChars(record.entry)
      ) {
        return null
      }
      if (
        typeof record.index !== 'number' ||
        !Number.isInteger(record.index) ||
        record.index < 0 ||
        record.index > MAX_ENTRY_IMAGE_INDEX
      ) {
        return null
      }
      return { kind: 'entry', entry: record.entry, index: record.index }
    }
    default:
      return null
  }
}

/** Bounded LRU store capturing `host:media-grant` records emitted by local `AgentHost`. */
export class LiveMediaGrantStore {
  private readonly grants = new Map<string, MediaGrantRecord>()

  handle(message: HostToMain): boolean {
    if (message.type !== 'host:media-grant') return false
    const { grant } = message
    if (!grant || typeof grant.token !== 'string' || typeof grant.path !== 'string') return true
    this.grants.delete(grant.token)
    this.grants.set(grant.token, grant)
    while (this.grants.size > MAX_GRANT_CACHE) {
      const oldest = this.grants.keys().next().value
      if (oldest === undefined) break
      this.grants.delete(oldest)
    }
    return true
  }

  resolve(token: string, sessionId: string): MediaGrantRecord | null {
    const grant = this.grants.get(token)
    if (!grant || grant.sessionId !== sessionId) return null
    this.grants.delete(token)
    this.grants.set(token, grant)
    return grant
  }

  clear(): void {
    this.grants.clear()
  }
}

function parseImageDimensions(
  mimeType: string,
  bytes: Buffer,
): { width: number; height: number } | null {
  if (mimeType === 'image/png') {
    if (bytes.length < 24 || bytes.toString('latin1', 12, 16) !== 'IHDR') return null
    const width = bytes.readUInt32BE(16)
    const height = bytes.readUInt32BE(20)
    return width > 0 && height > 0 ? { width, height } : null
  }
  if (mimeType === 'image/gif') {
    if (bytes.length < 10) return null
    const width = bytes.readUInt16LE(6)
    const height = bytes.readUInt16LE(8)
    return width > 0 && height > 0 ? { width, height } : null
  }
  if (mimeType === 'image/jpeg') {
    let i = 2
    while (i + 1 < bytes.length) {
      if (bytes[i] !== 0xff) {
        i++
        continue
      }
      while (i < bytes.length && bytes[i] === 0xff) i++
      if (i >= bytes.length) break
      const marker = bytes[i]!
      i++
      if (marker === 0xd9 || marker === 0xda) break
      if ((marker >= 0xd0 && marker <= 0xd7) || marker === 0x01) continue
      if (i + 2 > bytes.length) break
      const segLen = bytes.readUInt16BE(i)
      if (segLen < 2 || i + segLen > bytes.length) break
      const isSof =
        (marker >= 0xc0 && marker <= 0xc3) ||
        (marker >= 0xc5 && marker <= 0xc7) ||
        (marker >= 0xc9 && marker <= 0xcb) ||
        (marker >= 0xcd && marker <= 0xcf)
      if (isSof && segLen >= 7) {
        const height = bytes.readUInt16BE(i + 3)
        const width = bytes.readUInt16BE(i + 5)
        return width > 0 && height > 0 ? { width, height } : null
      }
      i += segLen
    }
    return null
  }
  if (mimeType === 'image/webp') {
    if (bytes.length < 30) return null
    const chunk = bytes.toString('latin1', 12, 16)
    if (chunk === 'VP8X') {
      const width = 1 + (bytes[24]! | (bytes[25]! << 8) | (bytes[26]! << 16))
      const height = 1 + (bytes[27]! | (bytes[28]! << 8) | (bytes[29]! << 16))
      return width > 0 && height > 0 ? { width, height } : null
    }
    if (chunk === 'VP8L' && bytes[20] === 0x2f) {
      const bits = bytes.readUInt32LE(21)
      const width = (bits & 0x3fff) + 1
      const height = ((bits >>> 14) & 0x3fff) + 1
      return width > 0 && height > 0 ? { width, height } : null
    }
    if (chunk === 'VP8 ' && bytes[23] === 0x9d && bytes[24] === 0x01 && bytes[25] === 0x2a) {
      const width = bytes.readUInt16LE(26) & 0x3fff
      const height = bytes.readUInt16LE(28) & 0x3fff
      return width > 0 && height > 0 ? { width, height } : null
    }
    return null
  }
  if (mimeType === 'image/bmp') {
    if (bytes.length < 26) return null
    const width = bytes.readInt32LE(18)
    const height = Math.abs(bytes.readInt32LE(22))
    return width > 0 && height > 0 ? { width, height } : null
  }
  if (mimeType === 'image/x-icon') {
    if (bytes.length < 8) return null
    const width = bytes[6] === 0 ? 256 : bytes[6]!
    const height = bytes[7] === 0 ? 256 : bytes[7]!
    return width > 0 && height > 0 ? { width, height } : null
  }
  return null
}

function dimsWithinLimit(dims: { width: number; height: number } | null): boolean {
  if (!dims) return true
  return (
    dims.width >= 1 &&
    dims.height >= 1 &&
    dims.width <= MAX_THREAD_IMAGE_DIMENSION &&
    dims.height <= MAX_THREAD_IMAGE_DIMENSION &&
    dims.width * dims.height <= MAX_THREAD_IMAGE_PIXELS
  )
}

function finalizeRasterBytes(bytes: Buffer, expectedMime?: string): WireThreadMediaResult {
  if (bytes.length === 0) return { status: 'not_found' }
  if (bytes.length > MAX_THREAD_IMAGE_BYTES) {
    return { status: 'too_large', size: bytes.length }
  }
  const detected = imageType(bytes)
  if (!detected || !SUPPORTED_RASTER_MIMES.has(detected)) {
    return { status: 'not_media' }
  }
  if (expectedMime && SUPPORTED_RASTER_MIMES.has(expectedMime) && detected !== expectedMime) {
    return { status: 'not_media' }
  }
  const dims = parseImageDimensions(detected, bytes)
  if (!dimsWithinLimit(dims)) {
    return { status: 'too_large', size: bytes.length }
  }
  return {
    status: 'ready',
    mimeType: detected,
    size: bytes.length,
    ...(dims ? { width: dims.width, height: dims.height } : {}),
    base64: bytes.toString('base64'),
  }
}

function toBuffer(raw: unknown): Buffer | null {
  if (Buffer.isBuffer(raw)) return raw
  if (raw instanceof Uint8Array) return Buffer.from(raw.buffer, raw.byteOffset, raw.byteLength)
  if (raw instanceof ArrayBuffer) return Buffer.from(raw)
  if (ArrayBuffer.isView(raw)) {
    return Buffer.from(raw.buffer, raw.byteOffset, raw.byteLength)
  }
  if (typeof raw === 'string') {
    return Buffer.from(raw, 'base64')
  }
  return null
}

async function readVerifiedLocalFile(
  grantedPath: string,
  grant: MediaGrant,
): Promise<WireThreadMediaResult> {
  if (grant.kind !== 'image' || !SUPPORTED_RASTER_MIMES.has(grant.mimeType)) {
    return { status: 'not_media' }
  }
  if (grant.tooLarge || grant.size > MAX_THREAD_IMAGE_BYTES) {
    return { status: 'too_large', size: grant.size }
  }
  if (grant.size <= 0) return { status: 'not_found' }
  // The host already resolved aliases and checked the session's access to this real path.
  if ((await realpath(grantedPath)) !== grantedPath) return { status: 'forbidden' }
  const flags =
    fsConstants.O_RDONLY |
    (process.platform !== 'win32' && typeof fsConstants.O_NOFOLLOW === 'number'
      ? fsConstants.O_NOFOLLOW
      : 0)
  const handle = await open(grantedPath, flags)
  try {
    const info = await handle.stat()
    if (
      !info.isFile() ||
      info.size !== grant.size ||
      (grant.mtimeMs !== undefined && info.mtimeMs !== grant.mtimeMs)
    ) {
      return { status: 'not_found' }
    }
    const buf = Buffer.allocUnsafe(info.size)
    let offset = 0
    while (offset < info.size) {
      const { bytesRead } = await handle.read(buf, offset, info.size - offset, offset)
      if (bytesRead === 0) return { status: 'not_found' }
      offset += bytesRead
    }
    return finalizeRasterBytes(buf, grant.mimeType)
  } finally {
    await handle.close()
  }
}

async function readRemoteMediaImage(
  port: HostRequester,
  projectPath: string,
  filePath: string,
  sessionId: string,
): Promise<WireThreadMediaResult> {
  const chunks: Buffer[] = []
  let offset = 0
  let totalSize: number | null = null
  let expectedMime: string | undefined
  let version: string | undefined
  for (let i = 0; i < REMOTE_MEDIA_MAX_CHUNKS; i++) {
    const raw = await (port.request as (method: string, params: unknown) => Promise<unknown>)(
      'media.read',
      {
        projectPath,
        path: filePath,
        sessionId,
        offset,
        length: REMOTE_MEDIA_CHUNK_BYTES,
      },
    )
    if (!raw || typeof raw !== 'object') return { status: 'failed' }
    const rec = raw as Record<string, unknown>
    if (rec.kind === 'not_found' || rec.kind === 'forbidden' || rec.kind === 'not_media') {
      return { status: rec.kind }
    }
    if (rec.kind !== 'granted' || !rec.media || typeof rec.media !== 'object') {
      return { status: 'failed' }
    }
    const media = rec.media as Record<string, unknown>
    const kind = media.kind as MediaKind
    const mimeType = typeof media.mimeType === 'string' ? media.mimeType : ''
    if (kind !== 'image' || !SUPPORTED_RASTER_MIMES.has(mimeType)) {
      return { status: 'not_media' }
    }
    const size = cleanSize(media.size)
    if (size === undefined || size <= 0) return { status: 'not_found' }
    if (size > MAX_THREAD_IMAGE_BYTES) return { status: 'too_large', size }
    const reportedVersion = typeof media.version === 'string' ? media.version : undefined
    if (totalSize === null) {
      totalSize = size
      expectedMime = mimeType
      version = reportedVersion
    } else if (size !== totalSize || (version && reportedVersion && reportedVersion !== version)) {
      return { status: 'failed' }
    }
    const chunk = toBuffer(rec.bytes)
    if (!chunk) return { status: 'failed' }
    if (chunk.length === 0) break
    if (offset + chunk.length > MAX_THREAD_IMAGE_BYTES) {
      return { status: 'too_large', size: offset + chunk.length }
    }
    chunks.push(chunk)
    offset += chunk.length
    if (offset >= totalSize) break
  }
  if (totalSize === null || offset !== totalSize) return { status: 'failed' }
  return finalizeRasterBytes(Buffer.concat(chunks), expectedMime)
}

export interface ReadThreadMediaParams {
  port: HostRequester
  sessionId: string
  projectPath: string | null
  remote: boolean
  source: WireImageSource
  mediaGrants?: Pick<LiveMediaGrantStore, 'resolve'>
  findEntry?: (entryId: string) => ThreadEntry | undefined
}

/** Lazily loads and validates a single thread image by blob hash, replica entry ref, or authorized file path. */
export async function readThreadMedia({
  port,
  sessionId,
  projectPath,
  remote,
  source,
  mediaGrants,
  findEntry,
}: ReadThreadMediaParams): Promise<WireThreadMediaResult> {
  try {
    if (source.kind === 'blob') {
      const blob = await port.request('sessions.blob', { sessionId, hash: source.hash })
      const bytes = toBuffer(blob?.bytes)
      if (!bytes) return { status: 'not_found' }
      return finalizeRasterBytes(bytes, cleanMime(blob?.mimeType))
    }

    if (source.kind === 'entry') {
      const entry = findEntry?.(source.entry)
      if (!entry) return { status: 'not_found' }
      const item =
        entry.kind === 'user'
          ? entry.content[source.index]
          : entry.kind === 'tool'
            ? toolContentItems(entry)[source.index]
            : undefined
      if (!item || item.type !== 'ref' || item.ref.kind !== 'image') {
        return { status: 'not_found' }
      }
      if ('blob' in item.ref && SHA256_HEX.test(item.ref.blob)) {
        const blob = await port.request('sessions.blob', { sessionId, hash: item.ref.blob })
        const bytes = toBuffer(blob?.bytes)
        if (!bytes) return { status: 'not_found' }
        return finalizeRasterBytes(bytes, cleanMime(blob?.mimeType))
      }
      if ('data' in item.ref && typeof item.ref.data === 'string') {
        const estimated = Math.floor((item.ref.data.length * 3) / 4)
        if (estimated > MAX_THREAD_IMAGE_BYTES + 4) {
          return { status: 'too_large', size: estimated }
        }
        const bytes = Buffer.from(item.ref.data, 'base64')
        return finalizeRasterBytes(bytes, cleanMime(item.ref.mimeType))
      }
      return { status: 'not_found' }
    }

    if (source.kind === 'file') {
      if (!projectPath) return { status: 'forbidden' }
      if (remote) {
        return await readRemoteMediaImage(port, projectPath, source.path, sessionId)
      }
      const outcome = await port.request('media.open', {
        projectPath,
        path: source.path,
        sessionId,
      })
      if (!outcome || typeof outcome !== 'object') return { status: 'failed' }
      if (
        outcome.kind === 'not_found' ||
        outcome.kind === 'forbidden' ||
        outcome.kind === 'not_media'
      ) {
        return { status: outcome.kind }
      }
      if (outcome.kind !== 'granted' || !outcome.grant) return { status: 'failed' }
      const { grant } = outcome
      const token = mediaUrlToken(grant.url)
      const grantedRecord = token ? mediaGrants?.resolve(token, sessionId) : null
      if (!grantedRecord || grantedRecord.mimeType !== grant.mimeType)
        return { status: 'forbidden' }
      return await readVerifiedLocalFile(grantedRecord.path, grant)
    }

    return { status: 'not_found' }
  } catch (error: unknown) {
    const code =
      typeof error === 'object' && error !== null && 'code' in error
        ? String((error as { code?: unknown }).code)
        : ''
    if (code === 'not_found' || code === 'ENOENT') return { status: 'not_found' }
    if (code === 'forbidden' || code === 'EACCES' || code === 'EPERM')
      return { status: 'forbidden' }
    return { status: 'failed' }
  }
}
