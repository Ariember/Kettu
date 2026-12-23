// Bounded, host-verified session blob reader for DecisionEntry media & HTML previews.
// Never accepts raw blob hashes from the wire: resolves authoritative hashes from the
// current DecisionEntry (or its recorded history snapshot) by optionId and optional version.
import { Buffer } from 'node:buffer'
import { GENUI_FRAME_MAX_HTML_BYTES, validateGenUiHtml } from '@shared/genui'
import type { AttachmentBytes } from '@shared/agent-host'
import type { DecisionEntry } from '@shared/thread'
import { PreviewError } from './protocol'
import { parseDecisionOptionId } from './review-decisions'
import {
  buildDecisionPreviewWindow,
  type GenUiWindowLocale,
  type GenUiWindowTheme,
} from './review-genui-window'

export const MAX_DECISION_MEDIA_BYTES = 2 * 1024 * 1024

const HEX_64_RE = /^[a-f0-9]{64}$/
const SAFE_RASTER_MIMES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif'])

const LOAD_MEDIA_KEYS = new Set(['action', 'anchor', 'digest', 'optionId', 'version'])
const OPEN_HTML_KEYS = new Set([
  'action',
  'anchor',
  'digest',
  'optionId',
  'version',
  'theme',
  'locale',
])

export interface ParsedLoadDecisionMediaRequest {
  action: 'loadDecisionMedia'
  anchor: string
  digest: string
  optionId: string
  version?: number
}

export interface ParsedOpenDecisionHtmlRequest {
  action: 'openDecisionHtml'
  anchor: string
  digest: string
  optionId: string
  version?: number
  theme: GenUiWindowTheme
  locale: GenUiWindowLocale
}

export type ParsedDecisionMediaRequest =
  ParsedLoadDecisionMediaRequest | ParsedOpenDecisionHtmlRequest

export interface WireDecisionMediaResult {
  ok: true
  media: true
  anchor: string
  digest: string
  optionId: string
  version?: number
  mimeType: string
  dataBase64: string
}

export interface WireDecisionHtmlResult {
  ok: true
  decisionHtml: true
  anchor: string
  digest: string
  optionId: string
  version?: number
  document: string
  bridgeToken: string
}

export type SessionBlobReader = (
  sessionId: string,
  hash: string,
) => Promise<AttachmentBytes | { mimeType: string; bytes: Uint8Array | ArrayBuffer }>

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function parseHex64(value: unknown): string {
  if (typeof value !== 'string' || !HEX_64_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalVersion(value: unknown): number | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function parseDecisionMediaRequest(data: unknown): ParsedDecisionMediaRequest | null {
  if (!isRecord(data)) return null
  if (data.action === 'loadDecisionMedia') {
    for (const key of Object.keys(data)) {
      if (!LOAD_MEDIA_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    const optionId = parseDecisionOptionId(data.optionId)
    if (!optionId) throw new PreviewError('invalid_request')
    const version = parseOptionalVersion(data.version)
    return {
      action: 'loadDecisionMedia',
      anchor,
      digest,
      optionId,
      ...(version !== undefined ? { version } : {}),
    }
  }
  if (data.action === 'openDecisionHtml') {
    for (const key of Object.keys(data)) {
      if (!OPEN_HTML_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    const optionId = parseDecisionOptionId(data.optionId)
    if (!optionId) throw new PreviewError('invalid_request')
    const version = parseOptionalVersion(data.version)
    const theme = data.theme === 'dark' || data.theme === 'light' ? data.theme : undefined
    const locale = data.locale === 'zh' || data.locale === 'en' ? data.locale : undefined
    if (!theme || !locale) throw new PreviewError('invalid_request')
    return {
      action: 'openDecisionHtml',
      anchor,
      digest,
      optionId,
      ...(version !== undefined ? { version } : {}),
      theme,
      locale,
    }
  }
  return null
}

function findDecisionOption(entry: DecisionEntry, optionId: string, version?: number) {
  if (version === undefined || version === entry.version) {
    return entry.options.find((opt) => opt.id === optionId)
  }
  const snap = entry.history?.find((item) => item.version === version)
  return snap?.options.find((opt) => opt.id === optionId)
}

function toBuffer(raw: ArrayBuffer | Uint8Array): Buffer {
  if (raw instanceof Uint8Array) {
    return Buffer.from(raw.buffer, raw.byteOffset, raw.byteLength)
  }
  return Buffer.from(raw)
}

export async function loadDecisionMedia(params: {
  sessionId: string
  entry: DecisionEntry
  req: ParsedLoadDecisionMediaRequest
  readBlob: SessionBlobReader
}): Promise<WireDecisionMediaResult> {
  const { sessionId, entry, req, readBlob } = params
  const opt = findDecisionOption(entry, req.optionId, req.version)
  if (!opt) throw new PreviewError('not_found')

  const preview = opt.preview
  const hash =
    preview.kind === 'image'
      ? typeof preview.blob === 'string' && HEX_64_RE.test(preview.blob)
        ? preview.blob
        : typeof preview.pngBlob === 'string' && HEX_64_RE.test(preview.pngBlob)
          ? preview.pngBlob
          : undefined
      : typeof preview.pngBlob === 'string' && HEX_64_RE.test(preview.pngBlob)
        ? preview.pngBlob
        : undefined
  if (!hash) throw new PreviewError('operation_restricted')

  const blob = await readBlob(sessionId, hash)
  const mime = typeof blob?.mimeType === 'string' ? blob.mimeType.trim().toLowerCase() : ''
  if (!SAFE_RASTER_MIMES.has(mime)) {
    throw new PreviewError('operation_restricted')
  }
  const buf = toBuffer(blob.bytes)
  if (buf.byteLength === 0 || buf.byteLength > MAX_DECISION_MEDIA_BYTES) {
    throw new PreviewError('operation_restricted')
  }

  return {
    ok: true,
    media: true,
    anchor: req.anchor,
    digest: req.digest,
    optionId: req.optionId,
    ...(req.version !== undefined ? { version: req.version } : {}),
    mimeType: mime,
    dataBase64: buf.toString('base64'),
  }
}

export async function openDecisionHtml(params: {
  sessionId: string
  entry: DecisionEntry
  req: ParsedOpenDecisionHtmlRequest
  allowLocalHtmlWindow: boolean
  readBlob: SessionBlobReader
}): Promise<WireDecisionHtmlResult> {
  const { sessionId, entry, req, allowLocalHtmlWindow, readBlob } = params
  if (!allowLocalHtmlWindow) {
    throw new PreviewError('operation_restricted')
  }
  const opt = findDecisionOption(entry, req.optionId, req.version)
  if (!opt) throw new PreviewError('not_found')

  const htmlHash =
    opt.preview.kind === 'html' &&
    typeof opt.preview.htmlBlob === 'string' &&
    HEX_64_RE.test(opt.preview.htmlBlob)
      ? opt.preview.htmlBlob
      : undefined
  if (!htmlHash) throw new PreviewError('operation_restricted')

  const blob = await readBlob(sessionId, htmlHash)
  const buf = toBuffer(blob.bytes)
  if (buf.byteLength === 0 || buf.byteLength > GENUI_FRAME_MAX_HTML_BYTES) {
    throw new PreviewError('operation_restricted')
  }
  const html = buf.toString('utf8')
  if (!validateGenUiHtml(html).ok) {
    throw new PreviewError('operation_restricted')
  }

  const built = buildDecisionPreviewWindow({
    html,
    theme: req.theme,
    locale: req.locale,
  })
  return {
    ok: true,
    decisionHtml: true,
    anchor: req.anchor,
    digest: req.digest,
    optionId: req.optionId,
    ...(req.version !== undefined ? { version: req.version } : {}),
    document: built.document,
    bridgeToken: built.bridgeToken,
  }
}
