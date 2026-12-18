// Bounded single-file artifact export over host `artifacts.export` (docx/md/pptx/xlsx/csv).
// Enforces type/version/sheet validation, 6 MiB binary cap, and refuses multi-file silent drops.
import { Buffer } from 'node:buffer'
import { isImagePath } from '@shared/artifact-document'
import { CONTENT_ENTRIES, type ArtifactTypeName } from '@shared/artifact-types'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export const MAX_EXPORT_BYTES = 6 * 1024 * 1024
export const MAX_EXPORT_SHEET_INDEX = 255

export type HostExportFormat = 'docx' | 'md' | 'pptx' | 'xlsx' | 'csv'

const ALL_HOST_FORMATS: readonly HostExportFormat[] = ['docx', 'md', 'pptx', 'xlsx', 'csv']

export const HOST_EXPORT_FORMATS: Readonly<Record<ArtifactTypeName, readonly HostExportFormat[]>> =
  {
    document: ['docx', 'md'],
    slides: ['pptx'],
    sheet: ['xlsx', 'csv'],
  }

const WINDOWS_RESERVED = new Set([
  'CON',
  'AUX',
  'NUL',
  'PRN',
  'CLOCK$',
  'COM1',
  'COM2',
  'COM3',
  'COM4',
  'COM5',
  'COM6',
  'COM7',
  'COM8',
  'COM9',
  'LPT1',
  'LPT2',
  'LPT3',
  'LPT4',
  'LPT5',
  'LPT6',
  'LPT7',
  'LPT8',
  'LPT9',
])

export type WireExportResult =
  | {
      action: 'export'
      status: 'ready'
      id: string
      version: number
      format: HostExportFormat
      suggestedName: string
      extension: HostExportFormat
      size: number
      base64: string
    }
  | {
      action: 'export'
      status: 'too_large'
      id: string
      version: number
      format: HostExportFormat
      size: number
      maxBytes: number
    }
  | {
      action: 'export'
      status: 'multi_file'
      id: string
      version: number
      format: HostExportFormat
      fileCount: number
    }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function toUint8Array(value: unknown): Uint8Array | null {
  if (value instanceof ArrayBuffer) return new Uint8Array(value)
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
  }
  return null
}

function fileExtensionLower(filePath: string): string | null {
  if (
    !filePath ||
    hasControlChars(filePath) ||
    filePath.includes('..') ||
    filePath.includes('\\')
  ) {
    return null
  }
  const slash = filePath.lastIndexOf('/')
  const name = slash >= 0 ? filePath.slice(slash + 1) : filePath
  const dot = name.lastIndexOf('.')
  if (dot <= 0 || dot + 1 >= name.length) return null
  return name.slice(dot + 1).toLowerCase()
}

export function safeExportFilename(rawTitle: unknown, format: HostExportFormat): string {
  const base = typeof rawTitle === 'string' ? rawTitle : ''
  const cleaned = base
    .replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ')
    .replace(/[\\/:*?"<>|]/g, '')
    .trim()
    .slice(0, 76)
    .replace(/^[.\s]+|[.\s]+$/g, '')
  const stemHead = (cleaned.split('.')[0] ?? '').toUpperCase()
  const stem = !cleaned || WINDOWS_RESERVED.has(stemHead) ? 'Artifact' : cleaned
  return `${stem}.${format}`
}

export function parseHostExportFormat(value: unknown): HostExportFormat {
  if (typeof value !== 'string' || !(ALL_HOST_FORMATS as readonly string[]).includes(value)) {
    throw new PreviewError('invalid_request')
  }
  return value as HostExportFormat
}

export function parseExportSheet(value: unknown, format: HostExportFormat): number | undefined {
  if (value === undefined) return undefined
  if (format !== 'csv') throw new PreviewError('invalid_request')
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value < 0 ||
    value > MAX_EXPORT_SHEET_INDEX
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export async function exportSingleArtifact(
  port: HostRequester,
  summary: { id: string; title: string; kind: string },
  version: number,
  format: HostExportFormat,
  sheet: number | undefined,
  maxStructuredBytes: number,
): Promise<WireExportResult> {
  if (summary.kind !== 'document' && summary.kind !== 'slides' && summary.kind !== 'sheet') {
    throw new PreviewError('operation_restricted')
  }
  const expectedType: ArtifactTypeName = summary.kind
  if (!(HOST_EXPORT_FORMATS[expectedType] as readonly string[]).includes(format)) {
    throw new PreviewError('operation_restricted')
  }

  const read: unknown = await port.request('artifacts.read', { id: summary.id, version })
  if (
    !isRecord(read) ||
    read.version !== version ||
    !Array.isArray(read.files) ||
    !isRecord(read.type) ||
    read.type.name !== expectedType
  ) {
    throw new PreviewError('conflict')
  }

  // Markdown with images exports as a folder; never drop images silently.
  if (format === 'md') {
    const imageCount = read.files.filter(
      (f) => isRecord(f) && typeof f.path === 'string' && isImagePath(f.path),
    ).length
    if (imageCount > 0) {
      return {
        action: 'export',
        status: 'multi_file',
        id: summary.id,
        version,
        format,
        fileCount: imageCount + 1,
      }
    }
  }

  // Validate CSV sheet index strictly against the requested version's workbook.
  if (format === 'csv') {
    const sheetIdx = sheet ?? 0
    const entry = read.files.find((f) => isRecord(f) && f.path === CONTENT_ENTRIES.sheet) as
      Record<string, unknown> | undefined
    if (!entry || nonNegInt(entry.size) > maxStructuredBytes) {
      throw new PreviewError('request_failed')
    }
    const bookFile = await port.request('artifacts.file', {
      id: summary.id,
      version,
      path: CONTENT_ENTRIES.sheet,
    })
    if (bookFile.bytes.byteLength > maxStructuredBytes) {
      throw new PreviewError('request_failed')
    }
    let parsedBook: unknown
    try {
      const text = new TextDecoder('utf-8', { fatal: false }).decode(new Uint8Array(bookFile.bytes))
      parsedBook = JSON.parse(text)
    } catch {
      throw new PreviewError('request_failed')
    }
    if (
      !isRecord(parsedBook) ||
      !Array.isArray(parsedBook.sheets) ||
      parsedBook.sheets.length === 0
    ) {
      throw new PreviewError('request_failed')
    }
    if (sheetIdx >= parsedBook.sheets.length) {
      throw new PreviewError('invalid_request')
    }
  }

  const raw: unknown = await port.request(
    'artifacts.export',
    format === 'csv' && sheet !== undefined
      ? { id: summary.id, version, format, sheet }
      : { id: summary.id, version, format },
  )
  if (!isRecord(raw) || !Array.isArray(raw.files) || raw.files.length === 0) {
    throw new PreviewError('request_failed')
  }
  if (raw.files.length > 1) {
    return {
      action: 'export',
      status: 'multi_file',
      id: summary.id,
      version,
      format,
      fileCount: raw.files.length,
    }
  }

  const single = raw.files[0]
  if (!isRecord(single) || typeof single.path !== 'string') {
    throw new PreviewError('request_failed')
  }
  if (fileExtensionLower(single.path) !== format) {
    throw new PreviewError('request_failed')
  }
  const bytes = toUint8Array(single.bytes)
  if (!bytes) {
    throw new PreviewError('request_failed')
  }
  if (bytes.byteLength > MAX_EXPORT_BYTES) {
    return {
      action: 'export',
      status: 'too_large',
      id: summary.id,
      version,
      format,
      size: bytes.byteLength,
      maxBytes: MAX_EXPORT_BYTES,
    }
  }
  if (bytes.byteLength === 0 && (format === 'docx' || format === 'pptx' || format === 'xlsx')) {
    throw new PreviewError('request_failed')
  }

  const suggestedName = safeExportFilename(
    typeof raw.title === 'string' && raw.title.trim()
      ? raw.title
      : typeof read.title === 'string' && read.title.trim()
        ? read.title
        : summary.title,
    format,
  )

  return {
    action: 'export',
    status: 'ready',
    id: summary.id,
    version,
    format,
    suggestedName,
    extension: format,
    size: bytes.byteLength,
    base64: Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64'),
  }
}
