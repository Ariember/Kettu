// On-demand segmented transport for large `export.format` plugin exports.
// Preserves the single upstream `plugins.slotExport` RPC call semantics and the small-payload
// `views.slotExport` fast path while keeping every NDJSON frame well below the 7 MiB input/remote
// packet cap (`live-host.ts`, `live-remote-workspace.ts`) and 16 MiB output cap (`transport.rs`).
import { randomBytes } from 'node:crypto'
import type { HostParams } from '@shared/agent-host'
import { PLUGIN_EXPORT_LIMITS, type PluginSlotExportResult } from '@shared/plugin-slot-content'
import type { PluginViewError } from '@shared/plugin-views'
import { pluginSlotExport } from '../../../src/agent-host/validate/marketplace'
import { PreviewError, toSafeErrorCode } from './protocol'

export const MAX_PLUGIN_EXPORT_TEXT_CHARS = PLUGIN_EXPORT_LIMITS.part * PLUGIN_EXPORT_LIMITS.parts
export const MAX_PLUGIN_EXPORT_UPLOAD_CHUNK_CHARS = 2 * 1024 * 1024
export const MAX_PLUGIN_EXPORT_UPLOAD_CHUNKS = 1024
export const OUTPUT_INLINE_MAX_BYTES = 2 * 1024 * 1024
export const OUTPUT_CHUNK_RAW_BYTES = 1024 * 1024
export const MAX_PLUGIN_EXPORT_OUTPUT_BYTES = 256 * 1024 * 1024

const DEFAULT_MAX_ACTIVE_UPLOADS = 4
const DEFAULT_MAX_ACTIVE_DOWNLOADS = 4
const DEFAULT_UPLOAD_TTL_MS = 5 * 60 * 1000
const DEFAULT_DOWNLOAD_TTL_MS = 10 * 60 * 1000

const HEX32_ID = /^[a-f0-9]{32}$/
const STRICT_BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/
const EMPTY_BUF = Buffer.alloc(0)

const BEGIN_KEYS = new Set(['action', 'pluginId', 'entryId', 'of', 'title', 'type', 'totalChunks'])
const CHUNK_KEYS = new Set(['action', 'uploadId', 'index', 'text'])
const FINISH_KEYS = new Set(['action', 'uploadId'])
const READ_KEYS = new Set(['action', 'exportId', 'index'])
const ABORT_KEYS = new Set(['action', 'uploadId', 'exportId'])

export type MarketExportAction =
  | 'views.slotExportBegin'
  | 'views.slotExportChunk'
  | 'views.slotExportFinish'
  | 'views.slotExportRead'
  | 'views.slotExportAbort'

export type ParsedSlotExportRequest =
  | {
      action: 'views.slotExportBegin'
      meta: Omit<HostParams<'plugins.slotExport'>, 'text'>
      totalChunks: number
    }
  | {
      action: 'views.slotExportChunk'
      uploadId: string
      index: number
      text: string
    }
  | {
      action: 'views.slotExportFinish'
      uploadId: string
    }
  | {
      action: 'views.slotExportRead'
      exportId: string
      index: number
    }
  | {
      action: 'views.slotExportAbort'
      uploadId?: string
      exportId?: string
    }

export interface WireSlotExportStreamMeta {
  exportId: string
  totalChunks: number
  totalBytes: number
}

export interface WireSlotExportInlineOrStreamResponse {
  action: 'views.slotExport' | 'views.slotExportFinish'
  ok: boolean
  name?: string
  content?: Extract<PluginSlotExportResult, { ok: true }>['content']
  stream?: WireSlotExportStreamMeta
  error?: PluginViewError
}

export interface WireSlotExportBeginResponse {
  action: 'views.slotExportBegin'
  ok: true
  uploadId: string
}

export interface WireSlotExportChunkResponse {
  action: 'views.slotExportChunk'
  ok: true
  uploadId: string
  index: number
}

export interface WireSlotExportReadResponse {
  action: 'views.slotExportRead'
  ok: boolean
  exportId: string
  index?: number
  totalChunks?: number
  base64?: string
  done?: boolean
  error?: PluginViewError
}

export interface WireSlotExportAbortResponse {
  action: 'views.slotExportAbort'
  ok: true
}

export interface MarketExportOptions {
  inlineOutputMaxBytes?: number
  outputChunkRawBytes?: number
  maxOutputBytes?: number
  maxActiveUploads?: number
  maxActiveDownloads?: number
  uploadTtlMs?: number
  downloadTtlMs?: number
  now?: () => number
}

interface UploadSession {
  rowId: number
  meta: Omit<HostParams<'plugins.slotExport'>, 'text'>
  totalChunks: number
  chunks: string[]
  totalChars: number
  updatedAt: number
}

interface DownloadSession {
  rowId: number
  chunks: Buffer[]
  totalBytes: number
  updatedAt: number
}

function assertAllowedKeys(record: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseHexId(value: unknown): string {
  if (typeof value !== 'string' || !HEX32_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseNonNegInt(value: unknown, max: number): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > max) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function isMarketExportAction(action: unknown): action is MarketExportAction {
  return (
    action === 'views.slotExportBegin' ||
    action === 'views.slotExportChunk' ||
    action === 'views.slotExportFinish' ||
    action === 'views.slotExportRead' ||
    action === 'views.slotExportAbort'
  )
}

export function parseSlotExportRequest(
  action: MarketExportAction,
  data: Record<string, unknown>,
): ParsedSlotExportRequest {
  switch (action) {
    case 'views.slotExportBegin': {
      assertAllowedKeys(data, BEGIN_KEYS)
      const totalChunks = parseNonNegInt(data.totalChunks, MAX_PLUGIN_EXPORT_UPLOAD_CHUNKS)
      if (totalChunks < 1) throw new PreviewError('invalid_request')
      let validated: HostParams<'plugins.slotExport'>
      try {
        validated = pluginSlotExport({
          pluginId: data.pluginId,
          entryId: data.entryId,
          of: data.of,
          title: data.title,
          ...(data.type !== undefined ? { type: data.type } : {}),
          text: '',
        })
      } catch {
        throw new PreviewError('invalid_request')
      }
      const { text: _unused, ...meta } = validated
      void _unused
      return { action, meta, totalChunks }
    }
    case 'views.slotExportChunk': {
      assertAllowedKeys(data, CHUNK_KEYS)
      const uploadId = parseHexId(data.uploadId)
      const index = parseNonNegInt(data.index, MAX_PLUGIN_EXPORT_UPLOAD_CHUNKS - 1)
      if (
        typeof data.text !== 'string' ||
        data.text.length > MAX_PLUGIN_EXPORT_UPLOAD_CHUNK_CHARS
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action, uploadId, index, text: data.text }
    }
    case 'views.slotExportFinish': {
      assertAllowedKeys(data, FINISH_KEYS)
      return { action, uploadId: parseHexId(data.uploadId) }
    }
    case 'views.slotExportRead': {
      assertAllowedKeys(data, READ_KEYS)
      return {
        action,
        exportId: parseHexId(data.exportId),
        index: parseNonNegInt(data.index, 4096),
      }
    }
    case 'views.slotExportAbort': {
      assertAllowedKeys(data, ABORT_KEYS)
      const uploadId = data.uploadId !== undefined ? parseHexId(data.uploadId) : undefined
      const exportId = data.exportId !== undefined ? parseHexId(data.exportId) : undefined
      if (uploadId === undefined && exportId === undefined) {
        throw new PreviewError('invalid_request')
      }
      return {
        action,
        ...(uploadId !== undefined ? { uploadId } : {}),
        ...(exportId !== undefined ? { exportId } : {}),
      }
    }
  }
}

function fitsInlineOutput(
  content: Extract<PluginSlotExportResult, { ok: true }>['content'],
  inlineLimit: number,
): boolean {
  if (content.length > PLUGIN_EXPORT_LIMITS.parts) return false
  let estimated = 64
  for (const piece of content) {
    if ('text' in piece) {
      if (piece.text.length > inlineLimit) return false
      const utf8Bytes = Buffer.byteLength(piece.text, 'utf8')
      if (estimated + utf8Bytes + 24 > inlineLimit) return false
      estimated += Buffer.byteLength(JSON.stringify(piece.text), 'utf8') + 20
    } else {
      if (piece.base64.length > inlineLimit) return false
      estimated += piece.base64.length + 24
    }
    if (estimated > inlineLimit) return false
  }
  return true
}

function decodeContentIntoChunks(
  content: Extract<PluginSlotExportResult, { ok: true }>['content'],
  chunkRawBytes: number,
  maxOutputBytes: number,
):
  | { ok: true; chunks: Buffer[]; totalBytes: number }
  | { ok: false; code: 'too_large' | 'invalid' } {
  const pieces: Buffer[] = []
  let totalBytes = 0
  for (const piece of content) {
    let buf: Buffer
    if ('text' in piece) {
      if (typeof piece.text !== 'string') return { ok: false, code: 'invalid' }
      const byteLen = Buffer.byteLength(piece.text, 'utf8')
      if (totalBytes + byteLen > maxOutputBytes) return { ok: false, code: 'too_large' }
      buf = Buffer.from(piece.text, 'utf8')
    } else if ('base64' in piece) {
      if (typeof piece.base64 !== 'string') return { ok: false, code: 'invalid' }
      const compact = piece.base64.replace(/\s+/g, '')
      if (!STRICT_BASE64.test(compact)) return { ok: false, code: 'invalid' }
      const expectedBytes =
        compact.length === 0
          ? 0
          : (compact.length / 4) * 3 - (compact.endsWith('==') ? 2 : compact.endsWith('=') ? 1 : 0)
      if (totalBytes + expectedBytes > maxOutputBytes) return { ok: false, code: 'too_large' }
      buf = compact.length === 0 ? EMPTY_BUF : Buffer.from(compact, 'base64')
    } else {
      return { ok: false, code: 'invalid' }
    }
    totalBytes += buf.byteLength
    if (buf.byteLength > 0) pieces.push(buf)
  }

  const chunks: Buffer[] = []
  let currentParts: Buffer[] = []
  let currentBytes = 0

  const flush = (): void => {
    if (currentBytes === 0) return
    chunks.push(
      currentParts.length === 1 ? currentParts[0]! : Buffer.concat(currentParts, currentBytes),
    )
    currentParts = []
    currentBytes = 0
  }

  for (const piece of pieces) {
    let offset = 0
    while (offset < piece.byteLength) {
      const take = Math.min(chunkRawBytes - currentBytes, piece.byteLength - offset)
      currentParts.push(piece.subarray(offset, offset + take))
      currentBytes += take
      offset += take
      if (currentBytes >= chunkRawBytes) flush()
    }
  }
  flush()
  return { ok: true, chunks, totalBytes }
}

export class MarketExportStore {
  private readonly uploads = new Map<string, UploadSession>()
  private readonly downloads = new Map<string, DownloadSession>()
  private readonly inlineOutputMaxBytes: number
  private readonly outputChunkRawBytes: number
  private readonly maxOutputBytes: number
  private readonly maxActiveUploads: number
  private readonly maxActiveDownloads: number
  private readonly uploadTtlMs: number
  private readonly downloadTtlMs: number
  private readonly now: () => number
  private closed = false

  constructor(
    private readonly invokeHostExport: (
      params: HostParams<'plugins.slotExport'>,
    ) => Promise<PluginSlotExportResult>,
    private readonly sanitizeError: (error: PluginViewError | undefined) => PluginViewError,
    options: MarketExportOptions = {},
  ) {
    this.inlineOutputMaxBytes = options.inlineOutputMaxBytes ?? OUTPUT_INLINE_MAX_BYTES
    this.outputChunkRawBytes = options.outputChunkRawBytes ?? OUTPUT_CHUNK_RAW_BYTES
    this.maxOutputBytes = options.maxOutputBytes ?? MAX_PLUGIN_EXPORT_OUTPUT_BYTES
    this.maxActiveUploads = options.maxActiveUploads ?? DEFAULT_MAX_ACTIVE_UPLOADS
    this.maxActiveDownloads = options.maxActiveDownloads ?? DEFAULT_MAX_ACTIVE_DOWNLOADS
    this.uploadTtlMs = options.uploadTtlMs ?? DEFAULT_UPLOAD_TTL_MS
    this.downloadTtlMs = options.downloadTtlMs ?? DEFAULT_DOWNLOAD_TTL_MS
    this.now = options.now ?? (() => Date.now())
  }

  stats(): { activeUploads: number; activeDownloads: number } {
    this.pruneExpired()
    return {
      activeUploads: this.uploads.size,
      activeDownloads: this.downloads.size,
    }
  }

  close(): void {
    this.closed = true
    this.uploads.clear()
    this.downloads.clear()
  }

  private pruneExpired(): void {
    const now = this.now()
    for (const [id, session] of this.uploads) {
      if (now - session.updatedAt > this.uploadTtlMs) {
        this.uploads.delete(id)
      }
    }
    for (const [id, session] of this.downloads) {
      if (now - session.updatedAt > this.downloadTtlMs) {
        this.downloads.delete(id)
      }
    }
  }

  async runSlotExport(
    rowId: number,
    action: 'views.slotExport' | 'views.slotExportFinish',
    params: HostParams<'plugins.slotExport'>,
  ): Promise<WireSlotExportInlineOrStreamResponse> {
    this.pruneExpired()
    let result: PluginSlotExportResult
    try {
      result = await this.invokeHostExport(params)
    } catch (error) {
      return {
        action,
        ok: false,
        error: { code: 'request_failed', detail: toSafeErrorCode(error, 'request_failed') },
      }
    }
    if (this.closed) {
      return { action, ok: false, error: { code: 'unavailable' } }
    }
    if (!result.ok) {
      return { action, ok: false, error: this.sanitizeError(result.error) }
    }

    if (fitsInlineOutput(result.content, this.inlineOutputMaxBytes)) {
      return {
        action,
        ok: true,
        ...(result.name !== undefined ? { name: result.name } : {}),
        content: result.content,
      }
    }

    const decoded = decodeContentIntoChunks(
      result.content,
      this.outputChunkRawBytes,
      this.maxOutputBytes,
    )
    if (!decoded.ok) {
      return {
        action,
        ok: false,
        error: {
          code: decoded.code === 'too_large' ? 'failed' : 'invalid',
          detail: decoded.code === 'too_large' ? 'output_too_large' : 'invalid_export_content',
        },
      }
    }
    if (decoded.chunks.length === 0) {
      return {
        action,
        ok: true,
        ...(result.name !== undefined ? { name: result.name } : {}),
        content: [],
      }
    }

    while (this.downloads.size >= this.maxActiveDownloads) {
      const oldest = this.downloads.keys().next().value
      if (oldest === undefined) break
      this.downloads.delete(oldest)
    }
    const exportId = randomBytes(16).toString('hex')
    this.downloads.set(exportId, {
      rowId,
      chunks: decoded.chunks,
      totalBytes: decoded.totalBytes,
      updatedAt: this.now(),
    })
    return {
      action,
      ok: true,
      ...(result.name !== undefined ? { name: result.name } : {}),
      stream: {
        exportId,
        totalChunks: decoded.chunks.length,
        totalBytes: decoded.totalBytes,
      },
    }
  }

  async handle(
    rowId: number,
    req: ParsedSlotExportRequest,
  ): Promise<
    | WireSlotExportBeginResponse
    | WireSlotExportChunkResponse
    | WireSlotExportInlineOrStreamResponse
    | WireSlotExportReadResponse
    | WireSlotExportAbortResponse
  > {
    this.pruneExpired()
    switch (req.action) {
      case 'views.slotExportBegin': {
        while (this.uploads.size >= this.maxActiveUploads) {
          const oldest = this.uploads.keys().next().value
          if (oldest === undefined) break
          this.uploads.delete(oldest)
        }
        const uploadId = randomBytes(16).toString('hex')
        this.uploads.set(uploadId, {
          rowId,
          meta: req.meta,
          totalChunks: req.totalChunks,
          chunks: [],
          totalChars: 0,
          updatedAt: this.now(),
        })
        return { action: 'views.slotExportBegin', ok: true, uploadId }
      }
      case 'views.slotExportChunk': {
        const session = this.uploads.get(req.uploadId)
        if (!session || session.rowId !== rowId) {
          throw new PreviewError('not_found')
        }
        if (req.index !== session.chunks.length || req.index >= session.totalChunks) {
          this.uploads.delete(req.uploadId)
          throw new PreviewError('invalid_request')
        }
        const nextChars = session.totalChars + req.text.length
        if (nextChars > MAX_PLUGIN_EXPORT_TEXT_CHARS) {
          this.uploads.delete(req.uploadId)
          throw new PreviewError('text_too_long')
        }
        session.chunks.push(req.text)
        session.totalChars = nextChars
        session.updatedAt = this.now()
        return {
          action: 'views.slotExportChunk',
          ok: true,
          uploadId: req.uploadId,
          index: req.index,
        }
      }
      case 'views.slotExportFinish': {
        const session = this.uploads.get(req.uploadId)
        if (!session || session.rowId !== rowId) {
          return {
            action: 'views.slotExportFinish',
            ok: false,
            error: { code: 'not_found' },
          }
        }
        // Release upload memory immediately before awaiting the plugin host call.
        this.uploads.delete(req.uploadId)
        if (session.chunks.length !== session.totalChunks) {
          return {
            action: 'views.slotExportFinish',
            ok: false,
            error: { code: 'invalid', detail: 'incomplete_upload' },
          }
        }
        const joinedText = session.chunks.join('')
        let params: HostParams<'plugins.slotExport'>
        try {
          params = pluginSlotExport({
            ...session.meta,
            text: joinedText,
          })
        } catch {
          return {
            action: 'views.slotExportFinish',
            ok: false,
            error: { code: 'invalid' },
          }
        }
        return this.runSlotExport(rowId, 'views.slotExportFinish', params)
      }
      case 'views.slotExportRead': {
        const session = this.downloads.get(req.exportId)
        if (!session || session.rowId !== rowId) {
          return {
            action: 'views.slotExportRead',
            ok: false,
            exportId: req.exportId,
            error: { code: 'not_found' },
          }
        }
        if (req.index >= session.chunks.length) {
          return {
            action: 'views.slotExportRead',
            ok: false,
            exportId: req.exportId,
            error: { code: 'invalid' },
          }
        }
        const chunk = session.chunks[req.index]!
        const base64 = chunk.toString('base64')
        const done = req.index === session.chunks.length - 1
        // Release already-consumed preceding chunks as sequential reading advances.
        for (let i = 0; i < req.index; i++) {
          session.chunks[i] = EMPTY_BUF
        }
        session.updatedAt = this.now()
        if (done) {
          this.downloads.delete(req.exportId)
        }
        return {
          action: 'views.slotExportRead',
          ok: true,
          exportId: req.exportId,
          index: req.index,
          totalChunks: session.chunks.length,
          base64,
          done,
        }
      }
      case 'views.slotExportAbort': {
        if (req.uploadId !== undefined) {
          const upload = this.uploads.get(req.uploadId)
          if (upload && upload.rowId === rowId) {
            this.uploads.delete(req.uploadId)
          }
        }
        if (req.exportId !== undefined) {
          const download = this.downloads.get(req.exportId)
          if (download && download.rowId === rowId) {
            this.downloads.delete(req.exportId)
          }
        }
        return { action: 'views.slotExportAbort', ok: true }
      }
    }
  }
}
