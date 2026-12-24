// Bounded single-file and multi-file artifact export over host `artifacts.export` and
// `artifacts.file` (docx/md/pptx/xlsx/csv/svg/mmd/html). Enforces type/version/sheet validation,
// per-file and bundle size caps, path safety, and never drops attached images silently.
import { Buffer } from 'node:buffer'
import { isImagePath } from '@shared/artifact-document'
import { ARTIFACT_ENTRY, artifactPathProblem } from '@shared/artifact-files'
import { CONTENT_ENTRIES, type ArtifactTypeName } from '@shared/artifact-types'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export const MAX_EXPORT_BYTES = 6 * 1024 * 1024
export const MAX_EXPORT_BUNDLE_BYTES = 24 * 1024 * 1024
export const MAX_EXPORT_BUNDLE_FILES = 128
export const MAX_EXPORT_SHEET_INDEX = 255

export type HostExportFormat = 'docx' | 'md' | 'pptx' | 'xlsx' | 'csv' | 'svg' | 'mmd' | 'html'

const ALL_HOST_FORMATS: readonly HostExportFormat[] = [
  'docx',
  'md',
  'pptx',
  'xlsx',
  'csv',
  'svg',
  'mmd',
  'html',
]

export const HOST_EXPORT_FORMATS: Readonly<
  Record<ArtifactTypeName | 'web' | 'canvas', readonly HostExportFormat[]>
> = {
  diagram: ['svg', 'mmd'],
  document: ['docx', 'md'],
  slides: ['pptx'],
  sheet: ['xlsx', 'csv'],
  web: ['html'],
  canvas: ['html'],
}

const DISALLOWED_BUNDLE_EXTENSIONS = new Set([
  'app',
  'bash',
  'bat',
  'cmd',
  'com',
  'command',
  'cpl',
  'dll',
  'dmg',
  'exe',
  'hta',
  'inf',
  'jar',
  'jse',
  'lnk',
  'msi',
  'msp',
  'php',
  'pif',
  'pkg',
  'pl',
  'ps1',
  'py',
  'rb',
  'reg',
  'scr',
  'sh',
  'url',
  'vbe',
  'vbs',
  'wsf',
  'wsh',
  'zsh',
])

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

export interface WireExportBundleFile {
  path: string
  size: number
  base64: string
}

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
      status: 'ready_bundle'
      id: string
      version: number
      format: HostExportFormat
      suggestedFolder: string
      totalSize: number
      files: WireExportBundleFile[]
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
  return `${safeExportFolderName(rawTitle)}.${format}`
}

export function safeExportFolderName(rawTitle: unknown): string {
  const base = typeof rawTitle === 'string' ? rawTitle : ''
  const cleaned = base
    .replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ')
    .replace(/[\\/:*?"<>|]/g, '')
    .trim()
    .slice(0, 76)
    .replace(/^[.\s]+|[.\s]+$/g, '')
  const stemHead = (cleaned.split('.')[0] ?? '').toUpperCase()
  return !cleaned || WINDOWS_RESERVED.has(stemHead) ? 'Artifact' : cleaned
}

function validateBundleEntryPath(filePath: string, format: HostExportFormat): string {
  if (
    typeof filePath !== 'string' ||
    !filePath ||
    filePath.length > 512 ||
    hasControlChars(filePath) ||
    filePath.includes('\\') ||
    filePath.startsWith('/') ||
    /^[a-zA-Z]:/.test(filePath) ||
    artifactPathProblem(filePath) !== null
  ) {
    throw new PreviewError('request_failed')
  }
  const segments = filePath.split('/')
  for (const seg of segments) {
    if (!seg || seg === '.' || seg === '..' || seg.includes(':') || /[. ]$/.test(seg)) {
      throw new PreviewError('request_failed')
    }
    const stemHead = (seg.split('.')[0] ?? '').toUpperCase()
    if (WINDOWS_RESERVED.has(stemHead)) {
      throw new PreviewError('request_failed')
    }
  }
  const ext = fileExtensionLower(filePath)
  if (ext && DISALLOWED_BUNDLE_EXTENSIONS.has(ext)) {
    throw new PreviewError('request_failed')
  }
  if (format === 'md' && ext !== 'md' && !isImagePath(filePath)) {
    throw new PreviewError('request_failed')
  }
  return filePath
}

function buildBundleExportResult(
  id: string,
  version: number,
  format: HostExportFormat,
  rawTitle: unknown,
  rawFiles: readonly { path: string; bytes: Uint8Array }[],
): WireExportResult {
  if (rawFiles.length === 0 || rawFiles.length > MAX_EXPORT_BUNDLE_FILES) {
    throw new PreviewError('request_failed')
  }
  const seenLower = new Set<string>()
  let totalSize = 0
  const files: WireExportBundleFile[] = []
  for (const entry of rawFiles) {
    const safePath = validateBundleEntryPath(entry.path, format)
    const lower = safePath.toLowerCase()
    if (seenLower.has(lower)) {
      throw new PreviewError('request_failed')
    }
    seenLower.add(lower)
    const size = entry.bytes.byteLength
    if (size > MAX_EXPORT_BYTES) {
      return {
        action: 'export',
        status: 'too_large',
        id,
        version,
        format,
        size,
        maxBytes: MAX_EXPORT_BYTES,
      }
    }
    totalSize += size
    if (totalSize > MAX_EXPORT_BUNDLE_BYTES) {
      return {
        action: 'export',
        status: 'too_large',
        id,
        version,
        format,
        size: totalSize,
        maxBytes: MAX_EXPORT_BUNDLE_BYTES,
      }
    }
    files.push({
      path: safePath,
      size,
      base64: Buffer.from(
        entry.bytes.buffer,
        entry.bytes.byteOffset,
        entry.bytes.byteLength,
      ).toString('base64'),
    })
  }
  return {
    action: 'export',
    status: 'ready_bundle',
    id,
    version,
    format,
    suggestedFolder: safeExportFolderName(rawTitle),
    totalSize,
    files,
  }
}

export function parseHostExportFormat(value: unknown): HostExportFormat {
  if (typeof value !== 'string' || !(ALL_HOST_FORMATS as readonly string[]).includes(value)) {
    throw new PreviewError('invalid_request')
  }
  return value as HostExportFormat
}

export function parseExportSheet(value: unknown, format: HostExportFormat): number | undefined {
  if (value === undefined) return undefined
  if (format !== 'csv' && format !== 'svg' && format !== 'mmd')
    throw new PreviewError('invalid_request')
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
  if (
    summary.kind !== 'document' &&
    summary.kind !== 'slides' &&
    summary.kind !== 'sheet' &&
    summary.kind !== 'diagram' &&
    summary.kind !== 'web' &&
    summary.kind !== 'canvas'
  ) {
    throw new PreviewError('operation_restricted')
  }
  const allowedFormats = HOST_EXPORT_FORMATS[summary.kind]
  if (!(allowedFormats as readonly string[]).includes(format)) {
    throw new PreviewError('operation_restricted')
  }

  const read: unknown = await port.request('artifacts.read', { id: summary.id, version })
  if (!isRecord(read) || read.version !== version || !Array.isArray(read.files)) {
    throw new PreviewError('conflict')
  }

  // Raw HTML/Canvas export reads the version's stored files (single .html or multi-file folder).
  if (format === 'html') {
    if (read.files.length === 0) {
      throw new PreviewError('request_failed')
    }
    if (read.files.length > MAX_EXPORT_BUNDLE_FILES) {
      return {
        action: 'export',
        status: 'too_large',
        id: summary.id,
        version,
        format,
        size: read.files.length,
        maxBytes: MAX_EXPORT_BUNDLE_FILES,
      }
    }
    const collected: { path: string; bytes: Uint8Array }[] = []
    let totalSize = 0
    for (const fileInfo of read.files) {
      if (!isRecord(fileInfo) || typeof fileInfo.path !== 'string') {
        throw new PreviewError('request_failed')
      }
      const safePath = validateBundleEntryPath(fileInfo.path, 'html')
      let bytes: Uint8Array | null
      if (safePath === ARTIFACT_ENTRY && typeof read.html === 'string' && read.html.length > 0) {
        bytes = new TextEncoder().encode(read.html)
      } else {
        const res: unknown = await port.request('artifacts.file', {
          id: summary.id,
          version,
          path: safePath,
        })
        bytes = isRecord(res) ? toUint8Array(res.bytes) : null
      }
      if (!bytes) throw new PreviewError('request_failed')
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
      totalSize += bytes.byteLength
      if (totalSize > MAX_EXPORT_BUNDLE_BYTES) {
        return {
          action: 'export',
          status: 'too_large',
          id: summary.id,
          version,
          format,
          size: totalSize,
          maxBytes: MAX_EXPORT_BUNDLE_BYTES,
        }
      }
      collected.push({ path: safePath, bytes })
    }
    const title = typeof read.title === 'string' && read.title.trim() ? read.title : summary.title
    if (collected.length === 1) {
      const only = collected[0]!
      const ext = fileExtensionLower(only.path)
      if (ext === 'html' || ext === 'htm') {
        return {
          action: 'export',
          status: 'ready',
          id: summary.id,
          version,
          format: 'html',
          suggestedName: safeExportFilename(title, 'html'),
          extension: 'html',
          size: only.bytes.byteLength,
          base64: Buffer.from(
            only.bytes.buffer,
            only.bytes.byteOffset,
            only.bytes.byteLength,
          ).toString('base64'),
        }
      }
    }
    return buildBundleExportResult(summary.id, version, 'html', title, collected)
  }

  const expectedType = summary.kind as ArtifactTypeName
  if (!isRecord(read.type) || read.type.name !== expectedType) {
    throw new PreviewError('conflict')
  }

  // A page or sheet index must belong to the requested version.
  const indexed = format === 'csv' || format === 'svg' || format === 'mmd'
  if (indexed) {
    const contentPath = format === 'csv' ? CONTENT_ENTRIES.sheet : CONTENT_ENTRIES.diagram
    const sheetIdx = sheet ?? 0
    const entry = read.files.find((f) => isRecord(f) && f.path === contentPath) as
      Record<string, unknown> | undefined
    if (!entry || nonNegInt(entry.size) > maxStructuredBytes) {
      throw new PreviewError('request_failed')
    }
    const bookFile = await port.request('artifacts.file', {
      id: summary.id,
      version,
      path: contentPath,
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
    if (!isRecord(parsedBook)) throw new PreviewError('request_failed')
    const items = format === 'csv' ? parsedBook.sheets : parsedBook.pages
    if (!Array.isArray(items) || items.length === 0) throw new PreviewError('request_failed')
    if (sheetIdx >= items.length) {
      throw new PreviewError('invalid_request')
    }
  }

  const raw: unknown = await port.request(
    'artifacts.export',
    indexed && sheet !== undefined
      ? { id: summary.id, version, format, sheet }
      : { id: summary.id, version, format },
  )
  if (!isRecord(raw) || !Array.isArray(raw.files) || raw.files.length === 0) {
    throw new PreviewError('request_failed')
  }
  if (raw.files.length > 1) {
    const bundleFiles: { path: string; bytes: Uint8Array }[] = []
    for (const item of raw.files) {
      if (!isRecord(item) || typeof item.path !== 'string') {
        throw new PreviewError('request_failed')
      }
      const bytes = toUint8Array(item.bytes)
      if (!bytes) throw new PreviewError('request_failed')
      bundleFiles.push({ path: item.path, bytes })
    }
    const rawTitle =
      typeof raw.title === 'string' && raw.title.trim()
        ? raw.title
        : typeof read.title === 'string' && read.title.trim()
          ? read.title
          : summary.title
    return buildBundleExportResult(summary.id, version, format, rawTitle, bundleFiles)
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
