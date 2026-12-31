import { Buffer } from 'node:buffer'
import { createHash, randomUUID } from 'node:crypto'
import { constants as fsConstants, type Stats } from 'node:fs'
import { lstat, open, realpath } from 'node:fs/promises'
import nodePath from 'node:path'
import { platform, stderr } from 'node:process'
import type { HostEvent, Project } from '@shared/agent-host'
import {
  ATTACHMENT_BYTES,
  EMBED_BYTES,
  MEDIA_EMBED_BYTES,
  MODEL_IMAGE_TYPES,
} from '@shared/attachments'
import {
  FILE_MATCH_CHARS,
  FILE_READ_LIMIT,
  FILE_SEARCH_LIMIT,
  copyFileName,
  fileReadLimit,
  findDuplicateBatchMoveTarget,
  findSelfContainedBatchTarget,
  isDirectoryReadError,
  isHtmlPath,
  type FileContent,
  type FileList,
  type FileSearch,
  type ProjectLinkTarget,
} from '@shared/files'
import { changedFileCount, isChangeStatus, type ChangedFile, type FileDiff } from '@shared/git'
import { redactLogText } from '@shared/log/process-log'
import { REDACTED } from '@shared/log/redact'
import {
  DOCX_TYPE,
  OFFICE_PREVIEW_LIMIT,
  PPTX_TYPE,
  XLSX_TYPE,
  isMediaType,
  type MediaGrant,
  type MediaKind,
} from '@shared/media'
import { portErrorCode } from '@shared/port-rpc'
import {
  TEXT_ENCODINGS,
  isTextEncoding,
  type ShownDiffEncoding,
  type ShownEncoding,
  type TextEncoding,
} from '@shared/text-encoding'
import { modelImageType } from '../../../src/agent-host/attachments'
import { hostKernel } from '../../../src/agent-host/native-kernel'
import { isInside, samePath } from '../../../src/agent-host/paths'
import type { ServiceContext } from './live-services'
import { editorDocument } from './live-protocol'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import { workingPath } from './working'
import { openLocalPath, revealLocalPath, validateLocalActionPath } from './live-file-actions'
import type { LiveEditors } from './live-editors'
import {
  handleAttachmentHeld,
  handleAttachmentRead,
  handleAttachmentUpdate,
  readLocalUploadBytes,
} from './live-attachments'
import {
  AUDIO_PREVIEW_LIMIT,
  PDF_PREVIEW_LIMIT,
  PLAYABLE_AUDIO_TYPES,
  VIDEO_PROBE_CHUNK_BYTES,
  buildAudioPreview,
  extractOfficePreview,
  extractPdfPreview,
  inspectVideoMetadata,
} from './live-files-media'
import {
  VIEWER_PART_BYTES,
  VIEWER_PLAYER_LIMIT,
  VIEWER_SENSITIVE_FILE_RE,
  VIEWER_TTL_MS,
  parseViewerResume,
  type ViewerResume,
} from './live-viewer-resume'

export const IMAGE_PREVIEW_LIMIT = 4 * 1024 * 1024
export const MAX_IMAGE_DIMENSION = 8_192
export const MAX_IMAGE_PIXELS = 16_777_216
const MEDIA_HEAD_BYTES = 64 * 1024
const PLAYER_LIMIT = VIEWER_PLAYER_LIMIT
const SEARCH_QUERY_MAX_CHARS = 256
const SEARCH_QUERY_MAX_BYTES = 512
const SEARCH_RESPONSE_MAX_BYTES = 256 * 1024
const MAX_COPY_PATHS = 50
const MAX_DELETE_PATHS = 256
const MAX_SAVE_COPY_ATTEMPTS = 100
const MAX_DIFF_HUNKS = 200
const MAX_DIFF_LINES = 2_000
const MAX_DIFF_BYTES = 512 * 1024
const DIFF_CONTEXT_LINES = 3
const MAX_CHANGES_ENTRIES = 5_000
const SHA256_HEX_RE = /^[a-f0-9]{64}$/
const DIGEST_RE = /^[A-Za-z0-9._:-]{1,128}$/
const GIT_REF_RE = /^[a-f0-9]{4,64}$/i
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/
const LOOPBACK_PREVIEW_URL_RE = /^http:\/\/(?:127\.0\.0\.1|localhost):\d{1,5}\/[^\s<>"']*$/i
const MAX_INSPECT_CHUNKS = 128
const INLINE_IMAGE_TYPES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp'])
const MEDIA_KINDS = new Set<MediaKind>(['image', 'audio', 'video', 'document'])
const GRANT_VERSION_RE = /^(\d+):([^:]+):([^:]+):([a-f0-9]{16})$/

export { TEXT_ENCODINGS, copyFileName }
export type WireTextEncoding = TextEncoding
export type WireShownEncoding = ShownEncoding
export type WireShownDiffEncoding = ShownDiffEncoding

function projectShownEncoding(value: unknown): ShownEncoding | undefined {
  if (!value || typeof value !== 'object') return undefined
  const rec = value as Record<string, unknown>
  const used = rec.used === null ? null : isTextEncoding(rec.used) ? rec.used : undefined
  const chosen = rec.chosen === null ? null : isTextEncoding(rec.chosen) ? rec.chosen : undefined
  if (used === undefined || chosen === undefined) return undefined
  return { used, chosen }
}

function projectShownDiffEncoding(value: unknown): ShownDiffEncoding | undefined {
  if (!value || typeof value !== 'object') return undefined
  const rec = value as Record<string, unknown>
  const before = rec.before === null ? null : isTextEncoding(rec.before) ? rec.before : undefined
  const after = rec.after === null ? null : isTextEncoding(rec.after) ? rec.after : undefined
  const chosen = rec.chosen === null ? null : isTextEncoding(rec.chosen) ? rec.chosen : undefined
  if (before === undefined || after === undefined || chosen === undefined) return undefined
  return { before, after, chosen }
}

function safeOutsidePath(value: unknown): value is string {
  if (typeof value !== 'string' || value.length === 0 || value.length > 4096) return false
  if (/[\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069]/u.test(value)) return false
  if (value.startsWith('//') || value.startsWith('\\\\') || value.startsWith('\\??\\')) {
    return false
  }
  return (
    value === '~' ||
    value.startsWith('~/') ||
    value.startsWith('~\\') ||
    value.startsWith('/') ||
    /^[a-z]:[\\/]/i.test(value)
  )
}

function safeDisplayText(value: unknown, maxLen = 4096): string | null {
  if (typeof value !== 'string' || value.length === 0 || value.length > maxLen) return null
  if (/[\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069]/u.test(value)) return null
  return value
}

function projectLinkTarget(raw: ProjectLinkTarget): ProjectLinkTarget {
  if (!raw || typeof raw !== 'object') throw new PreviewError('request_failed')
  if (
    raw.kind === 'inside' ||
    raw.kind === 'file' ||
    raw.kind === 'missing' ||
    raw.kind === 'loop'
  ) {
    return { kind: raw.kind }
  }
  if (raw.kind !== 'outside') throw new PreviewError('request_failed')
  if (!safePath(raw.path)) throw new PreviewError('request_failed')
  const target = safeDisplayText(raw.target)
  if (target === null || !raw.add || typeof raw.add !== 'object') {
    throw new PreviewError('request_failed')
  }
  const addRec = raw.add
  let add: Extract<ProjectLinkTarget, { kind: 'outside' }>['add']
  if (addRec.state === 'ok' || addRec.state === 'restricted' || addRec.state === 'no-project') {
    add = { state: addRec.state }
  } else if (addRec.state === 'added') {
    const within = safeDisplayText(addRec.within)
    if (within === null) throw new PreviewError('request_failed')
    add = { state: 'added', within }
  } else if (addRec.state === 'other-project') {
    const name = safeDisplayText(addRec.name, 256)
    if (name === null) throw new PreviewError('request_failed')
    add = { state: 'other-project', name }
  } else {
    throw new PreviewError('request_failed')
  }
  return { kind: 'outside', path: raw.path, target, add }
}

export type PreviewReason = 'too-large' | 'animated' | 'unsupported'

export type OpenLocalPath = (target: string) => Promise<boolean>

export type UploadFileReader = (localPath: string, limit: number) => Promise<Buffer>

export interface UploadPathGrant {
  grantId: string
  size: number
  isDirectory: boolean
}

export type UploadPathGranter = (
  localPath: string,
  expected?: { size: number | null; modified: number },
) => Promise<UploadPathGrant>

// Use the same narrow path vocabulary as the changes pane. Never translate an
// ambiguous name from a listing into a different writable path.
function safePath(value: unknown): value is string {
  return workingPath(value) && !value.includes('\\') && !/[\u202a-\u202e\u2066-\u2069]/u.test(value)
}

function relative(value: unknown): string {
  if (!safePath(value)) throw new PreviewError('invalid_path')
  return value
}

function optionalFolder(value: unknown): string {
  if (value === '') return ''
  return relative(value)
}

function fields(data: Record<string, unknown>, ...keys: string[]): void {
  if (
    Object.keys(data).length !== keys.length + 2 ||
    !['action', 'project', ...keys].every((key) => Object.hasOwn(data, key))
  )
    throw new PreviewError('invalid_request')
}

function optionalFields(
  data: Record<string, unknown>,
  required: readonly string[],
  optional: readonly string[],
): void {
  const allowed = new Set(['action', 'project', ...required, ...optional])
  for (const key of ['action', 'project', ...required]) {
    if (!Object.hasOwn(data, key)) throw new PreviewError('invalid_request')
  }
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('invalid_request')
  }
}

// The host enforces the canonical root, including symlink targets. Omit unsafe
// names altogether, since redacting a file name can alias another file.
function listing(list: FileList) {
  const digest =
    typeof list.digest === 'string' && DIGEST_RE.test(list.digest) ? list.digest : undefined
  if (list.unchanged === true) {
    return {
      paths: [] as string[],
      folders: [] as string[],
      ignored: [] as string[],
      ignoredFolders: [] as string[],
      externalSymlinks: [] as string[],
      truncated: Boolean(list.truncated),
      unchanged: true as const,
      ...(digest !== undefined ? { digest } : {}),
    }
  }
  let truncated = list.truncated
  let remaining = 4 * 1024 * 1024
  function keep(paths: string[] = []) {
    return paths.filter((path) => {
      if (path.length > remaining || !safePath(path)) {
        truncated = true
        return false
      }
      remaining -= path.length
      return true
    })
  }
  return {
    paths: keep(list.paths),
    folders: keep(list.folders),
    ignored: keep(list.ignored),
    ignoredFolders: keep(list.ignoredFolders),
    ...(Array.isArray(list.partialFolders) ? { partialFolders: keep(list.partialFolders) } : {}),
    externalSymlinks: keep(list.externalSymlinks),
    truncated,
    ...(digest !== undefined ? { digest } : {}),
  }
}

export const sensitiveFile = VIEWER_SENSITIVE_FILE_RE

function editorRequest(body: Record<string, unknown>, required: string[]): boolean {
  optionalFields(body, required, ['root', 'editor'])
  if (body.editor !== undefined && typeof body.editor !== 'boolean')
    throw new PreviewError('invalid_request')
  return body.editor === true
}

function documentText(value: unknown, limit: number): string {
  if (typeof value !== 'string' || /[\0\p{Cs}]/u.test(value))
    throw new PreviewError('invalid_request')
  if (Buffer.byteLength(value) > limit) throw new PreviewError('text_too_long')
  return value
}

export function checkedText(value: unknown, limit = FILE_READ_LIMIT): string {
  const text = documentText(value, limit)
  if (text.includes(REDACTED) || redactLogText(text) !== text)
    throw new PreviewError('operation_restricted')
  return text
}

function decodeBoundedBase64(raw: unknown, maxBytes: number): Buffer {
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const trimmed = raw.trim()
  if (trimmed.length === 0) return Buffer.alloc(0)
  const maxEncoded = Math.ceil(maxBytes / 3) * 4
  if (trimmed.length > maxEncoded) throw new PreviewError('text_too_long')
  if (trimmed.length % 4 !== 0 || !BASE64_RE.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  const bytes = Buffer.from(trimmed, 'base64')
  if (bytes.length > maxBytes) throw new PreviewError('text_too_long')
  return bytes
}

interface WireDiffLine {
  kind: 'context' | 'add' | 'remove'
  oldLine: number | null
  newLine: number | null
  text: string
}

interface WireDiffHunk {
  oldStart: number
  oldLines: number
  newStart: number
  newLines: number
  lines: WireDiffLine[]
}

interface FileDiffPreview {
  additions: number
  deletions: number
  hunks: Array<Array<Pick<WireDiffLine, 'oldLine' | 'newLine'> & { start: number; end: number }>>
  truncated: boolean
}

function sanitizeDiffLineText(raw: string): string {
  return redactLogText(
    raw
      .replace(/\r$/, '')
      .replace(/[\0\r\n]/g, ' ')
      .replace(/[\u202a-\u202e\u2066-\u2069]/gu, '')
      .replace(/\p{Cs}/gu, '\uFFFD'),
  )
}

function parseUnifiedPatch(patch: string): {
  hunks: WireDiffHunk[]
  additions: number
  deletions: number
  truncated: boolean
} {
  const hunks: WireDiffHunk[] = []
  let additions = 0
  let deletions = 0
  let totalLines = 0
  let totalBytes = 0
  let truncated = false
  let current: WireDiffHunk | null = null
  let oldLine = 0
  let newLine = 0
  const hunkHeaderRe = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/

  for (const rawLine of patch.split('\n')) {
    const match = hunkHeaderRe.exec(rawLine)
    if (match) {
      if (hunks.length >= MAX_DIFF_HUNKS) {
        truncated = true
        break
      }
      oldLine = Number(match[1])
      newLine = Number(match[3])
      current = {
        oldStart: oldLine,
        oldLines: match[2] !== undefined ? Number(match[2]) : 1,
        newStart: newLine,
        newLines: match[4] !== undefined ? Number(match[4]) : 1,
        lines: [],
      }
      hunks.push(current)
      continue
    }
    if (!current || rawLine.startsWith('\\')) continue
    const prefix = rawLine[0]
    if (prefix !== ' ' && prefix !== '+' && prefix !== '-') continue
    const text = sanitizeDiffLineText(rawLine.slice(1))
    const cost = Buffer.byteLength(text, 'utf8') + 24
    if (totalLines >= MAX_DIFF_LINES || totalBytes + cost > MAX_DIFF_BYTES) {
      truncated = true
      break
    }
    totalLines += 1
    totalBytes += cost
    if (prefix === '+') {
      additions += 1
      current.lines.push({ kind: 'add', oldLine: null, newLine, text })
      newLine += 1
    } else if (prefix === '-') {
      deletions += 1
      current.lines.push({ kind: 'remove', oldLine, newLine: null, text })
      oldLine += 1
    } else {
      current.lines.push({ kind: 'context', oldLine, newLine, text })
      oldLine += 1
      newLine += 1
    }
  }
  return { hunks, additions, deletions, truncated }
}

async function buildFileDiffView(
  diff: FileDiff,
  path: string,
  oldPath: string | null,
  ref: string | null,
) {
  const encoding = projectShownDiffEncoding(diff.encoding)
  const encodingPart = encoding !== undefined ? { encoding } : {}
  if (diff.binary) {
    return { kind: 'binary' as const, path, ...encodingPart }
  }
  if (diff.tooLarge) {
    if (typeof diff.patch === 'string' && diff.patch.length > 0) {
      const parsed = parseUnifiedPatch(diff.patch)
      return {
        kind: 'text' as const,
        path,
        oldPath,
        ref,
        partial: true,
        additions: parsed.additions,
        deletions: parsed.deletions,
        hunks: parsed.hunks,
        truncated: parsed.truncated,
        ...encodingPart,
      }
    }
    const reason =
      diff.tooLargeReason === 'diff-too-large' || diff.tooLargeReason === 'long-lines'
        ? diff.tooLargeReason
        : 'file-too-large'
    return { kind: 'too-large' as const, path, reason }
  }
  if (
    (diff.oldText !== null && typeof diff.oldText !== 'string') ||
    (diff.newText !== null && typeof diff.newText !== 'string')
  ) {
    throw new PreviewError('request_failed')
  }
  const before = diff.oldText ?? ''
  const after = diff.newText ?? ''
  // N-API would replace distinct unpaired surrogates with the same UTF-8 text.
  if (!before.isWellFormed() || !after.isWellFormed()) throw new PreviewError('request_failed')
  if (diff.oldText !== null && diff.newText !== null && before === after) {
    return { kind: 'same' as const, path, ...encodingPart }
  }
  const encoded = await hostKernel().fileDiffPreview(
    before,
    after,
    DIFF_CONTEXT_LINES,
    MAX_DIFF_HUNKS,
    MAX_DIFF_LINES,
  )
  if (encoded === null) {
    return { kind: 'too-large' as const, path, reason: 'diff-too-large' as const }
  }
  const preview = JSON.parse(encoded) as FileDiffPreview
  const { additions, deletions } = preview
  if (!additions && !deletions) return { kind: 'same' as const, path, ...encodingPart }

  // The byte budget applies to the sanitized text that actually crosses the pipe.
  const hunks: WireDiffHunk[] = []
  let totalBytes = 0
  let truncated = false
  for (const lines of preview.hunks) {
    const kept: WireDiffLine[] = []
    for (const { oldLine, newLine, start, end } of lines) {
      const source = oldLine === null ? after : before
      const text = sanitizeDiffLineText(source.slice(start, end))
      const cost = Buffer.byteLength(text, 'utf8') + 24
      if (totalBytes + cost > MAX_DIFF_BYTES) {
        truncated = true
        break
      }
      totalBytes += cost
      const kind = oldLine === null ? 'add' : newLine === null ? 'remove' : 'context'
      kept.push({ kind, oldLine, newLine, text })
    }
    if (kept.length === 0) break
    let hunkOldStart = 0
    let hunkOldLines = 0
    let hunkNewStart = 0
    let hunkNewLines = 0
    for (const line of kept) {
      if (line.oldLine !== null) {
        if (hunkOldStart === 0) hunkOldStart = line.oldLine
        hunkOldLines += 1
      }
      if (line.newLine !== null) {
        if (hunkNewStart === 0) hunkNewStart = line.newLine
        hunkNewLines += 1
      }
    }
    hunks.push({
      oldStart: hunkOldStart,
      oldLines: hunkOldLines,
      newStart: hunkNewStart,
      newLines: hunkNewLines,
      lines: kept,
    })
    if (truncated) break
  }
  return {
    kind: 'text' as const,
    path,
    oldPath,
    ref,
    partial: false,
    additions,
    deletions,
    hunks,
    truncated: truncated || preview.truncated,
    ...encodingPart,
  }
}

function projectChanges(raw: unknown) {
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const files: Array<{
    path: string
    oldPath: string | null
    status: ChangedFile['status']
    insertions: number | null
    deletions: number | null
  }> = []
  let truncated = false
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const rec = item as Record<string, unknown>
    if (!safePath(rec.path) || !isChangeStatus(rec.status)) continue
    if (files.length >= MAX_CHANGES_ENTRIES) {
      truncated = true
      break
    }
    const oldPath =
      rec.oldPath === null || rec.oldPath === undefined
        ? null
        : safePath(rec.oldPath)
          ? rec.oldPath
          : null
    const insertions =
      typeof rec.insertions === 'number' &&
      Number.isSafeInteger(rec.insertions) &&
      rec.insertions >= 0
        ? rec.insertions
        : null
    const deletions =
      typeof rec.deletions === 'number' && Number.isSafeInteger(rec.deletions) && rec.deletions >= 0
        ? rec.deletions
        : null
    files.push({ path: rec.path, oldPath, status: rec.status, insertions, deletions })
  }
  return { files, truncated }
}

// Only the four visible entries cross the bridge. Keep the list out of the
// editor's watcher lifecycle and prefer informative folders over dot directories.
function launcherRoots(list: FileList) {
  const rows: Array<{ name: string; folder: boolean }> = []
  const compare = (a: (typeof rows)[number], b: (typeof rows)[number]) =>
    Number(b.folder) - Number(a.folder) ||
    Number(a.name.startsWith('.')) - Number(b.name.startsWith('.')) ||
    a.name.localeCompare(b.name)
  for (const path of list.paths) {
    const slash = path.indexOf('/')
    const name = slash < 0 ? path : path.slice(0, slash)
    if (rows.some((row) => row.name === name) || !safePath(name)) continue
    const item = { name, folder: slash > 0 }
    if (rows.length === 4 && compare(item, rows[3]!) >= 0) continue
    rows.push(item)
    rows.sort(compare)
    if (rows.length > 4) rows.pop()
  }
  return rows
}

function checkedSearchQuery(value: unknown): string {
  if (typeof value !== 'string' || /[\0\r\n\p{Cs}]/u.test(value))
    throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (trimmed.length === 0) throw new PreviewError('invalid_request')
  if (
    Array.from(trimmed).length > SEARCH_QUERY_MAX_CHARS ||
    Buffer.byteLength(trimmed) > SEARCH_QUERY_MAX_BYTES
  ) {
    throw new PreviewError('text_too_long')
  }
  return trimmed
}

function sanitizeMatchText(value: string): string {
  const cleaned = value
    .replace(/[\0\r\n]/g, ' ')
    .replace(/[\u202a-\u202e\u2066-\u2069]/gu, '')
    .replace(/\p{Cs}/gu, '\uFFFD')
  const redacted = redactLogText(cleaned)
  if (redacted.length <= FILE_MATCH_CHARS) return redacted
  const chars = Array.from(redacted)
  return chars.length <= FILE_MATCH_CHARS ? redacted : chars.slice(0, FILE_MATCH_CHARS).join('')
}

function projectSearch(result: FileSearch) {
  if (
    !result ||
    typeof result !== 'object' ||
    !Array.isArray(result.matches) ||
    typeof result.truncated !== 'boolean'
  ) {
    throw new PreviewError('request_failed')
  }
  let truncated = result.truncated
  let remainingBytes = SEARCH_RESPONSE_MAX_BYTES
  const seen = new Set<string>()
  const matches: Array<{ path: string; line: number; text: string }> = []
  for (const item of result.matches) {
    if (!item || typeof item !== 'object') throw new PreviewError('request_failed')
    if (
      typeof item.line !== 'number' ||
      !Number.isSafeInteger(item.line) ||
      item.line < 1 ||
      typeof item.text !== 'string'
    ) {
      throw new PreviewError('request_failed')
    }
    if (!safePath(item.path) || sensitiveFile.test(item.path)) continue
    const key = `${item.path}\0${item.line}`
    if (seen.has(key)) continue
    seen.add(key)
    if (matches.length >= FILE_SEARCH_LIMIT) {
      truncated = true
      break
    }
    const text = sanitizeMatchText(item.text)
    const cost = Buffer.byteLength(item.path) + Buffer.byteLength(text) + 16
    if (cost > remainingBytes) {
      truncated = true
      break
    }
    remainingBytes -= cost
    matches.push({ path: item.path, line: item.line, text })
  }
  return { matches, truncated }
}

function outermostPaths(paths: string[]): string[] {
  const unique: string[] = []
  for (const item of paths) {
    if (!unique.includes(item)) unique.push(item)
  }
  return unique.filter(
    (item) => !unique.some((other) => other !== item && item.startsWith(other + '/')),
  )
}

function validSize(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('request_failed')
  }
  return value
}

function optionalDimension(value: unknown): number | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    return undefined
  }
  return value
}

function dimsWithinLimit(width: number, height: number): boolean {
  return (
    width >= 1 &&
    height >= 1 &&
    width <= MAX_IMAGE_DIMENSION &&
    height <= MAX_IMAGE_DIMENSION &&
    width * height <= MAX_IMAGE_PIXELS
  )
}

type InspectedImage =
  | { kind: 'ok'; width: number; height: number }
  | { kind: 'too-large'; width: number; height: number }
  | { kind: 'animated'; width?: number; height?: number }
  | { kind: 'unsupported' }

function inspectPng(bytes: Buffer): InspectedImage {
  if (bytes.length < 33 || bytes.subarray(0, 8).toString('hex') !== '89504e470d0a1a0a') {
    return { kind: 'unsupported' }
  }
  if (bytes.readUInt32BE(8) !== 13 || bytes.subarray(12, 16).toString('ascii') !== 'IHDR') {
    return { kind: 'unsupported' }
  }
  const width = bytes.readUInt32BE(16)
  const height = bytes.readUInt32BE(20)
  if (width === 0 || height === 0) return { kind: 'unsupported' }
  let pos = 8
  let chunks = 0
  while (pos + 12 <= bytes.length && chunks < MAX_INSPECT_CHUNKS) {
    chunks += 1
    const chunkLen = bytes.readUInt32BE(pos)
    const type = bytes.subarray(pos + 4, pos + 8).toString('ascii')
    const next = pos + 12 + chunkLen
    if (next > bytes.length || next <= pos) return { kind: 'unsupported' }
    if (type === 'acTL') return { kind: 'animated', width, height }
    if (type === 'IDAT' || type === 'IEND') break
    pos = next
  }
  return dimsWithinLimit(width, height)
    ? { kind: 'ok', width, height }
    : { kind: 'too-large', width, height }
}

function inspectJpeg(bytes: Buffer): InspectedImage {
  if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8 || bytes[2] !== 0xff) {
    return { kind: 'unsupported' }
  }
  let pos = 2
  let chunks = 0
  while (pos + 1 < bytes.length && chunks < MAX_INSPECT_CHUNKS * 4) {
    chunks += 1
    if (bytes[pos] !== 0xff) {
      pos += 1
      continue
    }
    while (pos < bytes.length && bytes[pos] === 0xff) pos += 1
    if (pos >= bytes.length) break
    const marker = bytes[pos]!
    pos += 1
    if (marker === 0xd9 || marker === 0xda) break
    if ((marker >= 0xd0 && marker <= 0xd7) || marker === 0x01) continue
    if (pos + 2 > bytes.length) break
    const segLen = bytes.readUInt16BE(pos)
    if (segLen < 2 || pos + segLen > bytes.length) break
    const isSof =
      (marker >= 0xc0 && marker <= 0xc3) ||
      (marker >= 0xc5 && marker <= 0xc7) ||
      (marker >= 0xc9 && marker <= 0xcb) ||
      (marker >= 0xcd && marker <= 0xcf)
    if (isSof && segLen >= 7) {
      const height = bytes.readUInt16BE(pos + 3)
      const width = bytes.readUInt16BE(pos + 5)
      if (width === 0 || height === 0) return { kind: 'unsupported' }
      return dimsWithinLimit(width, height)
        ? { kind: 'ok', width, height }
        : { kind: 'too-large', width, height }
    }
    pos += segLen
  }
  return { kind: 'unsupported' }
}

function skipGifSubBlocks(bytes: Buffer, start: number): number | null {
  let pos = start
  while (pos < bytes.length) {
    const len = bytes[pos]!
    pos += 1
    if (len === 0) return pos
    if (pos + len > bytes.length) return null
    pos += len
  }
  return null
}

function inspectGif(bytes: Buffer): InspectedImage {
  if (bytes.length < 14) return { kind: 'unsupported' }
  const header = bytes.subarray(0, 6).toString('ascii')
  if (header !== 'GIF87a' && header !== 'GIF89a') return { kind: 'unsupported' }
  const width = bytes.readUInt16LE(6)
  const height = bytes.readUInt16LE(8)
  if (width === 0 || height === 0) return { kind: 'unsupported' }
  const packed = bytes[10]!
  let pos = 13
  if ((packed & 0x80) !== 0) {
    pos += 3 * (1 << ((packed & 0x07) + 1))
    if (pos > bytes.length) return { kind: 'unsupported' }
  }
  let frames = 0
  let maxW = width
  let maxH = height
  let blocks = 0
  while (pos < bytes.length && blocks < MAX_INSPECT_CHUNKS * 4) {
    blocks += 1
    const introducer = bytes[pos]!
    pos += 1
    if (introducer === 0x3b) break
    if (introducer === 0x21) {
      if (pos >= bytes.length) return { kind: 'unsupported' }
      pos += 1 // extension label
      const next = skipGifSubBlocks(bytes, pos)
      if (next === null) return { kind: 'unsupported' }
      pos = next
    } else if (introducer === 0x2c) {
      if (pos + 9 > bytes.length) return { kind: 'unsupported' }
      const imgW = bytes.readUInt16LE(pos + 4)
      const imgH = bytes.readUInt16LE(pos + 6)
      const imgPacked = bytes[pos + 8]!
      pos += 9
      if (imgW === 0 || imgH === 0) return { kind: 'unsupported' }
      if (imgW > maxW) maxW = imgW
      if (imgH > maxH) maxH = imgH
      frames += 1
      if (frames > 1) return { kind: 'animated', width: maxW, height: maxH }
      if ((imgPacked & 0x80) !== 0) {
        pos += 3 * (1 << ((imgPacked & 0x07) + 1))
        if (pos > bytes.length) return { kind: 'unsupported' }
      }
      if (pos >= bytes.length) return { kind: 'unsupported' }
      pos += 1 // LZW min code size
      const next = skipGifSubBlocks(bytes, pos)
      if (next === null) return { kind: 'unsupported' }
      pos = next
    } else {
      return { kind: 'unsupported' }
    }
  }
  if (frames !== 1) return { kind: 'unsupported' }
  return dimsWithinLimit(maxW, maxH)
    ? { kind: 'ok', width: maxW, height: maxH }
    : { kind: 'too-large', width: maxW, height: maxH }
}

function inspectWebp(bytes: Buffer): InspectedImage {
  if (
    bytes.length < 20 ||
    bytes.subarray(0, 4).toString('ascii') !== 'RIFF' ||
    bytes.subarray(8, 12).toString('ascii') !== 'WEBP'
  ) {
    return { kind: 'unsupported' }
  }
  let pos = 12
  let width: number | undefined
  let height: number | undefined
  let chunks = 0
  while (pos + 8 <= bytes.length && chunks < MAX_INSPECT_CHUNKS) {
    chunks += 1
    const fourcc = bytes.subarray(pos, pos + 4).toString('ascii')
    const chunkLen = bytes.readUInt32LE(pos + 4)
    const payload = pos + 8
    const padded = chunkLen + (chunkLen & 1)
    if (payload + chunkLen > bytes.length || payload + padded < payload) {
      return { kind: 'unsupported' }
    }
    if (fourcc === 'ANIM' || fourcc === 'ANMF') {
      return {
        kind: 'animated',
        ...(width !== undefined && height !== undefined ? { width, height } : {}),
      }
    }
    if (fourcc === 'VP8X') {
      if (chunkLen < 10) return { kind: 'unsupported' }
      const flags = bytes[payload]!
      width = 1 + (bytes[payload + 4]! | (bytes[payload + 5]! << 8) | (bytes[payload + 6]! << 16))
      height = 1 + (bytes[payload + 7]! | (bytes[payload + 8]! << 8) | (bytes[payload + 9]! << 16))
      if ((flags & 0x02) !== 0) return { kind: 'animated', width, height }
    } else if (fourcc === 'VP8L' && width === undefined) {
      if (chunkLen < 5 || bytes[payload] !== 0x2f) return { kind: 'unsupported' }
      const bits = bytes.readUInt32LE(payload + 1)
      width = (bits & 0x3fff) + 1
      height = ((bits >> 14) & 0x3fff) + 1
    } else if (fourcc === 'VP8 ' && width === undefined) {
      if (
        chunkLen < 10 ||
        (bytes[payload]! & 0x01) !== 0 ||
        bytes[payload + 3] !== 0x9d ||
        bytes[payload + 4] !== 0x01 ||
        bytes[payload + 5] !== 0x2a
      ) {
        return { kind: 'unsupported' }
      }
      width = bytes.readUInt16LE(payload + 6) & 0x3fff
      height = bytes.readUInt16LE(payload + 8) & 0x3fff
    }
    pos = payload + padded
  }
  if (width === undefined || height === undefined || width === 0 || height === 0) {
    return { kind: 'unsupported' }
  }
  return dimsWithinLimit(width, height)
    ? { kind: 'ok', width, height }
    : { kind: 'too-large', width, height }
}

export function inspectImageBytes(mimeType: string, bytes: Buffer): InspectedImage {
  switch (mimeType) {
    case 'image/png':
      return inspectPng(bytes)
    case 'image/jpeg':
      return inspectJpeg(bytes)
    case 'image/gif':
      return inspectGif(bytes)
    case 'image/webp':
      return inspectWebp(bytes)
    default:
      return { kind: 'unsupported' }
  }
}

export type PreviewGrantRef = Pick<MediaGrant, 'size' | 'mtimeMs' | 'version'>

function matchesGrantFingerprint(bytes: Buffer, grant: PreviewGrantRef, mtimeMs?: number): boolean {
  if (bytes.length !== grant.size) return false
  if (
    mtimeMs !== undefined &&
    typeof grant.mtimeMs === 'number' &&
    Math.abs(mtimeMs - grant.mtimeMs) > 1
  ) {
    return false
  }
  if (typeof grant.version === 'string') {
    const parsed = GRANT_VERSION_RE.exec(grant.version)
    if (!parsed) return false
    const expectedSize = Number(parsed[1])
    const expectedHeadHash = parsed[4]
    if (expectedSize !== bytes.length) return false
    const actualHeadHash = createHash('sha256')
      .update(bytes.subarray(0, Math.min(bytes.length, MEDIA_HEAD_BYTES)))
      .digest('hex')
      .slice(0, 16)
    if (actualHeadHash !== expectedHeadHash) return false
  }
  return true
}

export type PreviewBytesResult =
  | { kind: 'bytes'; bytes: Buffer; mtimeMs?: number }
  | { kind: 'too-large'; size: number }
  | { kind: 'unavailable' }

export type PreviewBytesReader = (
  projectPath: string,
  relativePath: string,
  limit: number,
  grant: PreviewGrantRef,
) => Promise<PreviewBytesResult>

export type PreviewHeadTailResult =
  { kind: 'chunks'; head: Buffer; tail: Buffer; size: number } | { kind: 'unavailable' }

export type PreviewHeadTailReader = (
  projectPath: string,
  relativePath: string,
  chunkBytes: number,
  grant: PreviewGrantRef,
) => Promise<PreviewHeadTailResult>

export type RevealLocalPath = (target: string, isDirectory: boolean) => Promise<boolean>

interface ResolveProjectEntryOptions {
  allowDirectory: boolean
  blockSensitive: boolean
}

interface ResolvedProjectEntry {
  target: string
  stat: Stats
  isDirectory: boolean
}

function isFsErrorCode(error: unknown, ...codes: string[]): boolean {
  return (
    typeof error === 'object' &&
    error !== null &&
    'code' in error &&
    typeof (error as { code?: unknown }).code === 'string' &&
    codes.includes((error as { code: string }).code)
  )
}

// Resolves a relative entry strictly inside an already host-authorized project root.
// Walks every path segment with lstat (no symlinks, no cross-device mounts, no directory swap)
// and verifies canonical path containment.
async function resolveProjectEntry(
  projectPath: string,
  relativePath: string,
  options: ResolveProjectEntryOptions,
): Promise<ResolvedProjectEntry> {
  if (
    typeof projectPath !== 'string' ||
    projectPath.length === 0 ||
    projectPath.includes('\0') ||
    !nodePath.isAbsolute(projectPath) ||
    (platform === 'win32' && !/^[a-z]:[\\/]/i.test(projectPath))
  ) {
    throw new PreviewError('operation_restricted')
  }
  let canonicalRoot: string
  let rootStat: Stats
  try {
    canonicalRoot = await realpath(projectPath)
    rootStat = await lstat(canonicalRoot)
  } catch (error) {
    if (isFsErrorCode(error, 'ENOENT', 'ENOTDIR')) {
      throw new PreviewError('project_unavailable')
    }
    throw error
  }
  if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) {
    throw new PreviewError('operation_restricted')
  }
  const segments = relativePath.split('/')
  let current = canonicalRoot
  let currentStat = rootStat
  for (let i = 0; i < segments.length; i += 1) {
    const segment = segments[i]!
    if (!segment || segment === '.' || segment === '..' || segment.toLowerCase() === '.git') {
      throw new PreviewError('operation_restricted')
    }
    if (!currentStat.isDirectory() || currentStat.isSymbolicLink()) {
      throw new PreviewError('operation_restricted')
    }
    current = nodePath.join(current, segment)
    try {
      currentStat = await lstat(current)
    } catch (error) {
      if (isFsErrorCode(error, 'ENOENT', 'ENOTDIR')) {
        throw new PreviewError('not_found')
      }
      throw error
    }
    if (currentStat.isSymbolicLink() || currentStat.dev !== rootStat.dev) {
      throw new PreviewError('operation_restricted')
    }
    const isLast = i === segments.length - 1
    if (isLast) {
      if (options.allowDirectory) {
        if (!currentStat.isFile() && !currentStat.isDirectory()) {
          throw new PreviewError('operation_restricted')
        }
      } else if (!currentStat.isFile()) {
        throw new PreviewError('operation_restricted')
      }
    } else if (!currentStat.isDirectory()) {
      throw new PreviewError('operation_restricted')
    }
  }
  if (!isInside(current, canonicalRoot, platform)) {
    throw new PreviewError('operation_restricted')
  }
  let canonicalTarget: string
  try {
    canonicalTarget = await realpath(current)
  } catch (error) {
    if (isFsErrorCode(error, 'ENOENT', 'ENOTDIR')) {
      throw new PreviewError('not_found')
    }
    throw error
  }
  if (
    !samePath(canonicalTarget, current, platform) ||
    !isInside(canonicalTarget, canonicalRoot, platform)
  ) {
    throw new PreviewError('operation_restricted')
  }
  const realRel = nodePath.relative(canonicalRoot, canonicalTarget).replace(/\\/g, '/')
  if (!safePath(realRel) || (options.blockSensitive && sensitiveFile.test(realRel))) {
    throw new PreviewError('operation_restricted')
  }
  return {
    target: canonicalTarget,
    stat: currentStat,
    isDirectory: currentStat.isDirectory(),
  }
}

// Strict handle-verified reader inside an already host-authorized project root.
// Reuses resolveProjectEntry, opens with O_NOFOLLOW on POSIX, and re-verifies
// handle fstat identity and host grant fingerprint.
async function readProjectPreviewBytes(
  projectPath: string,
  relativePath: string,
  limit: number,
  grant: PreviewGrantRef,
): Promise<PreviewBytesResult> {
  const { target: canonicalTarget, stat: currentStat } = await resolveProjectEntry(
    projectPath,
    relativePath,
    { allowDirectory: false, blockSensitive: true },
  )
  const flags =
    fsConstants.O_RDONLY |
    (platform !== 'win32' && typeof fsConstants.O_NOFOLLOW === 'number'
      ? fsConstants.O_NOFOLLOW
      : 0)
  const handle = await open(canonicalTarget, flags)
  try {
    const info = await handle.stat()
    if (!info.isFile() || info.dev !== currentStat.dev) {
      throw new PreviewError('operation_restricted')
    }
    if (currentStat.ino !== 0 && info.ino !== currentStat.ino) {
      return { kind: 'unavailable' }
    }
    if (info.size <= 0) return { kind: 'unavailable' }
    if (info.size > limit) return { kind: 'too-large', size: info.size }
    if (info.size !== grant.size) return { kind: 'unavailable' }
    if (typeof grant.mtimeMs === 'number' && Math.abs(info.mtimeMs - grant.mtimeMs) > 1) {
      return { kind: 'unavailable' }
    }
    const buf = Buffer.allocUnsafe(limit + 1)
    let offset = 0
    while (offset < buf.length) {
      const { bytesRead } = await handle.read(buf, offset, buf.length - offset, offset)
      if (bytesRead === 0) break
      offset += bytesRead
    }
    if (offset === 0) return { kind: 'unavailable' }
    if (offset > limit) return { kind: 'too-large', size: Math.max(info.size, offset) }
    const bytes = buf.subarray(0, offset)
    if (!matchesGrantFingerprint(bytes, grant, info.mtimeMs)) {
      return { kind: 'unavailable' }
    }
    return { kind: 'bytes', bytes, mtimeMs: info.mtimeMs }
  } finally {
    await handle.close()
  }
}

async function readProjectHeadTail(
  projectPath: string,
  relativePath: string,
  chunkBytes: number,
  grant: PreviewGrantRef,
): Promise<PreviewHeadTailResult> {
  const { target: canonicalTarget, stat: currentStat } = await resolveProjectEntry(
    projectPath,
    relativePath,
    { allowDirectory: false, blockSensitive: true },
  )
  const flags =
    fsConstants.O_RDONLY |
    (platform !== 'win32' && typeof fsConstants.O_NOFOLLOW === 'number'
      ? fsConstants.O_NOFOLLOW
      : 0)
  const handle = await open(canonicalTarget, flags)
  try {
    const info = await handle.stat()
    if (!info.isFile() || info.dev !== currentStat.dev) {
      throw new PreviewError('operation_restricted')
    }
    if (currentStat.ino !== 0 && info.ino !== currentStat.ino) {
      return { kind: 'unavailable' }
    }
    if (info.size <= 0 || info.size !== grant.size) return { kind: 'unavailable' }
    if (typeof grant.mtimeMs === 'number' && Math.abs(info.mtimeMs - grant.mtimeMs) > 1) {
      return { kind: 'unavailable' }
    }
    const headLen = Math.min(info.size, chunkBytes)
    const head = Buffer.allocUnsafe(headLen)
    let headOff = 0
    while (headOff < headLen) {
      const { bytesRead } = await handle.read(head, headOff, headLen - headOff, headOff)
      if (bytesRead === 0) break
      headOff += bytesRead
    }
    const headBuf = head.subarray(0, headOff)
    if (info.size <= chunkBytes) {
      return { kind: 'chunks', head: headBuf, tail: headBuf, size: info.size }
    }
    const tailLen = Math.min(info.size, chunkBytes)
    const tailStart = info.size - tailLen
    const tail = Buffer.allocUnsafe(tailLen)
    let tailOff = 0
    while (tailOff < tailLen) {
      const { bytesRead } = await handle.read(tail, tailOff, tailLen - tailOff, tailStart + tailOff)
      if (bytesRead === 0) break
      tailOff += bytesRead
    }
    return { kind: 'chunks', head: headBuf, tail: tail.subarray(0, tailOff), size: info.size }
  } finally {
    await handle.close()
  }
}

function guessAttachmentMime(filePath: string): string | null {
  const dot = filePath.lastIndexOf('.')
  if (dot < 0) return null
  switch (filePath.slice(dot + 1).toLowerCase()) {
    case 'png':
      return 'image/png'
    case 'jpg':
    case 'jpeg':
      return 'image/jpeg'
    case 'gif':
      return 'image/gif'
    case 'webp':
      return 'image/webp'
    case 'svg':
      return 'image/svg+xml'
    case 'pdf':
      return 'application/pdf'
    case 'docx':
      return DOCX_TYPE
    case 'xlsx':
      return XLSX_TYPE
    case 'pptx':
      return PPTX_TYPE
    case 'mp3':
      return 'audio/mpeg'
    case 'wav':
      return 'audio/wav'
    case 'm4a':
      return 'audio/mp4'
    case 'ogg':
    case 'oga':
    case 'opus':
      return 'audio/ogg'
    case 'flac':
      return 'audio/flac'
    case 'mp4':
    case 'm4v':
      return 'video/mp4'
    case 'mov':
      return 'video/quicktime'
    case 'webm':
      return 'video/webm'
    case 'mkv':
      return 'video/x-matroska'
    case 'md':
    case 'markdown':
      return 'text/markdown'
    case 'csv':
      return 'text/csv'
    case 'json':
      return 'application/json'
    case 'html':
    case 'htm':
      return 'text/html'
    case 'txt':
    case 'rs':
    case 'ts':
    case 'tsx':
    case 'js':
    case 'jsx':
    case 'py':
    case 'go':
    case 'css':
    case 'toml':
    case 'yaml':
    case 'yml':
      return 'text/plain'
    default:
      return null
  }
}

function attachmentEmbedMode(
  isDirectory: boolean,
  mimeType: string | null,
  size: number,
): 'link' | 'inline-text' | 'inline-media' {
  if (isDirectory) return 'link'
  if (mimeType) {
    if (
      (mimeType.startsWith('text/') ||
        mimeType === 'application/json' ||
        mimeType === 'image/svg+xml') &&
      size <= EMBED_BYTES
    ) {
      return 'inline-text'
    }
    if (
      (mimeType.startsWith('image/') ||
        mimeType.startsWith('audio/') ||
        mimeType.startsWith('video/') ||
        mimeType === 'application/pdf') &&
      size <= MEDIA_EMBED_BYTES
    ) {
      return 'inline-media'
    }
  }
  return 'link'
}

interface Confirmation {
  projectPath: string
  path: string
  permanently: boolean
  nonce: string
  expires: number
}

const MAX_FILE_HISTORY_LIMIT = 30
const DEFAULT_FILE_HISTORY_LIMIT = 15
const MAX_FILE_HISTORY_SKIP = 500
const FILE_HISTORY_BATCH_CONCURRENCY = 6
const REMOTE_MEDIA_PART_BYTES = 1024 * 1024
const HOST_PREFIX_RE = /^kettu-host:[0-9a-f]{32}:([\s\S]*)$/
const HOST_QUALIFIED_RE = /^(kettu-host:[0-9a-f]{32}:)([\s\S]*)$/
const WINDOWS_ROOT_PATH_RE = /^(?:[a-z]:(?:[\\/]|$)|\\\\)/i

function stripHostPrefix(projectPath: string): string {
  const match = HOST_PREFIX_RE.exec(projectPath)
  return match ? match[1]! : projectPath
}

function splitHostPrefix(projectPath: string): { hostPrefix: string; bare: string } {
  const match = HOST_QUALIFIED_RE.exec(projectPath)
  return match ? { hostPrefix: match[1]!, bare: match[2]! } : { hostPrefix: '', bare: projectPath }
}

function normalizeRootForCompare(raw: string): string {
  const { hostPrefix, bare } = splitHostPrefix(raw)
  const trimmed = bare.replace(/[\\/]+$/, '')
  const normalized = trimmed.length === 0 ? bare : trimmed
  const isWin = WINDOWS_ROOT_PATH_RE.test(normalized)
  const canonical = isWin ? normalized.replace(/\\/g, '/').toLowerCase() : normalized
  return `${hostPrefix}${canonical}`
}

function sameWorkspaceRoot(a: string, b: string): boolean {
  return normalizeRootForCompare(a) === normalizeRootForCompare(b)
}

function rootBasename(folderPath: string): string {
  const bare = stripHostPrefix(folderPath).replace(/[\\/]+$/, '')
  const slash = Math.max(bare.lastIndexOf('/'), bare.lastIndexOf('\\'))
  return slash >= 0 ? bare.slice(slash + 1) || bare : bare
}

function rootParentSegment(folderPath: string): string | null {
  const bare = stripHostPrefix(folderPath).replace(/[\\/]+$/, '')
  const slash = Math.max(bare.lastIndexOf('/'), bare.lastIndexOf('\\'))
  if (slash <= 0) return null
  const parent = bare.slice(0, slash)
  const parentSlash = Math.max(parent.lastIndexOf('/'), parent.lastIndexOf('\\'))
  const segment = parentSlash >= 0 ? parent.slice(parentSlash + 1) : parent
  return segment || null
}

export interface WireWorkspaceRoot {
  path: string
  name: string
  hint: string | null
  label: string
  isPrimary: boolean
}

export function resolveWorkspaceRoots(
  projectPath: string,
  projects: readonly Project[],
): WireWorkspaceRoot[] {
  const fallbackName = rootBasename(projectPath)
  const single: WireWorkspaceRoot[] = [
    { path: projectPath, name: fallbackName, hint: null, label: fallbackName, isPrimary: true },
  ]
  const owner = projects.find((project) => {
    const folders =
      Array.isArray(project.folders) && project.folders.length > 0
        ? project.folders
        : [project.path]
    return folders.some((folder) => sameWorkspaceRoot(folder, projectPath))
  })
  if (!owner) return single
  const rawFolders =
    Array.isArray(owner.folders) && owner.folders.length > 0 ? owner.folders : [owner.path]
  const missingSet = new Set(
    (owner.missingFolders ?? []).map((folder) => normalizeRootForCompare(folder)),
  )
  const available: string[] = []
  const seen = new Set<string>()
  for (const folder of rawFolders) {
    if (typeof folder !== 'string' || folder.length === 0 || folder.includes('\0')) continue
    const key = normalizeRootForCompare(folder)
    if (seen.has(key)) continue
    if (owner.missing && sameWorkspaceRoot(folder, owner.path)) continue
    if (missingSet.has(key)) continue
    seen.add(key)
    available.push(folder)
  }
  if (available.length <= 1) return single
  const counts = new Map<string, number>()
  for (const folder of available) {
    const key = rootBasename(folder).toLowerCase()
    counts.set(key, (counts.get(key) ?? 0) + 1)
  }
  return available.map((folder) => {
    const name = rootBasename(folder)
    const duplicate = (counts.get(name.toLowerCase()) ?? 0) > 1
    const hint = duplicate ? rootParentSegment(folder) : null
    return {
      path: folder,
      name,
      hint,
      label: hint ? `${hint}/${name}` : name,
      isPrimary: sameWorkspaceRoot(folder, owner.path),
    }
  })
}

function extractRemoteMediaBytes(value: unknown): Buffer | null {
  if (value instanceof ArrayBuffer) {
    return Buffer.from(value)
  }
  if (ArrayBuffer.isView(value)) {
    return Buffer.from(value.buffer, value.byteOffset, value.byteLength)
  }
  return null
}

function inferTargetPlatform(projectPath: string, allowLocal: boolean): NodeJS.Platform {
  const bare = stripHostPrefix(projectPath)
  if (WINDOWS_ROOT_PATH_RE.test(bare)) return 'win32'
  if (!allowLocal) return 'linux'
  return platform
}

export interface FilesServiceOptions {
  remote?: boolean
  readBytes?: PreviewBytesReader
  readHeadTail?: PreviewHeadTailReader
  allowLocalFileActions?: boolean
  revealPath?: RevealLocalPath
  openPath?: OpenLocalPath
  readUploadFile?: UploadFileReader
  grantUploadPath?: UploadPathGranter
  editors?: LiveEditors
  onUnwatchError?: (code: SafeErrorCode) => void
  now?: () => number
}

function defaultReportUnwatchError(code: SafeErrorCode): void {
  stderr.write(`Files unwatch failed (${code}).\n`)
}

type ActiveViewerState = {
  kind: 'active'
  id: number
  session: string | null
  project: string
  root: string
  path: string
  stream: string
  mimeType: string
  bytes: Buffer
  offset: number
  expiresAt: number
  expiry: ReturnType<typeof setTimeout>
}

type ResumedViewerState = {
  kind: 'resumed'
  resume: ViewerResume
  expiresAt: number
  expiry: ReturnType<typeof setTimeout>
}

export class FilesService {
  private viewer?: ActiveViewerState | ResumedViewerState
  private viewerGeneration = 0

  clearViewer(): void {
    this.viewerGeneration += 1
    clearTimeout(this.viewer?.expiry)
    this.viewer = undefined
  }

  detachRow(id: number): void {
    if (!this.viewer) return
    const ownerId = this.viewer.kind === 'active' ? this.viewer.id : this.viewer.resume.id
    if (ownerId === id) this.clearViewer()
  }

  clearViewerForSession(sessionId: string): void {
    if (!this.viewer) return
    const ownerSession =
      this.viewer.kind === 'active' ? this.viewer.session : this.viewer.resume.session
    if (ownerSession === sessionId) this.clearViewer()
  }

  private expireViewerIfNeeded(): void {
    if (this.viewer && this.now() >= this.viewer.expiresAt) {
      this.clearViewer()
    }
  }

  hasActiveViewer(): boolean {
    this.pruneViewer()
    return this.viewer !== undefined
  }

  pruneViewer(): void {
    if (!this.viewer) return
    if (this.closed || this.now() >= this.viewer.expiresAt) {
      this.clearViewer()
      return
    }
    const ownerId = this.viewer.kind === 'active' ? this.viewer.id : this.viewer.resume.id
    const ownerSession =
      this.viewer.kind === 'active' ? this.viewer.session : this.viewer.resume.session
    const ownerProject =
      this.viewer.kind === 'active' ? this.viewer.project : this.viewer.resume.project
    const currentSession = this.currentRowSession(ownerId)
    if (
      currentSession === undefined ||
      currentSession !== ownerSession ||
      !this.rowMatchesWorkspace(ownerId, ownerProject)
    ) {
      this.clearViewer()
    }
  }

  restoreViewer(raw: ViewerResume): void {
    const parsed = parseViewerResume(raw)
    this.clearViewer()
    if (this.closed || this.remoteWorkspace) return
    const now = this.now()
    const remaining = Math.min(parsed.expiresAt - now, VIEWER_TTL_MS)
    if (remaining <= 0) return
    const currentSession = this.currentRowSession(parsed.id)
    if (currentSession === undefined || currentSession !== parsed.session) return
    if (!this.rowMatchesWorkspace(parsed.id, parsed.project)) return
    const expiresAt = now + remaining
    const expiry = setTimeout(() => this.clearViewer(), remaining)
    expiry.unref()
    this.viewer = {
      kind: 'resumed',
      resume: { ...parsed, expiresAt },
      expiresAt,
      expiry,
    }
  }

  private currentRowSession(id: number): string | null | undefined {
    if (this.closed) return undefined
    if (typeof this.ctx.boundSession === 'function') {
      return this.ctx.boundSession(id)
    }
    if (typeof this.ctx.session !== 'function') return null
    try {
      const key = this.ctx.session(id)
      return typeof key === 'string' && key.length > 0 ? key : undefined
    } catch (error) {
      if (error instanceof PreviewError && error.code === 'session_not_started') {
        return null
      }
      return undefined
    }
  }

  private async readAuthorizedViewerBytes(root: string, path: string) {
    const file = await this.ctx.port.request('files.read', {
      projectPath: root,
      path,
      asText: false,
    })
    if (file.path !== path || file.kind !== 'media') throw new PreviewError('operation_restricted')
    const { grant } = file
    if (
      !grant ||
      !isMediaType(grant.mimeType) ||
      !(
        (grant.kind === 'document' && grant.mimeType === 'application/pdf') ||
        (grant.kind === 'audio' && grant.mimeType.startsWith('audio/')) ||
        (grant.kind === 'video' && grant.mimeType.startsWith('video/'))
      )
    )
      throw new PreviewError('operation_restricted')
    const size = validSize(grant.size)
    const limit = grant.kind === 'document' ? PDF_PREVIEW_LIMIT : PLAYER_LIMIT
    if (grant.tooLarge || size > limit) throw new PreviewError('text_too_long')
    if (size === 0) throw new PreviewError('request_failed')
    return { grant, size }
  }

  private async viewerPart(id: number, project: string, body: Record<string, unknown>) {
    optionalFields(body, ['path', 'offset', 'stream'], ['root'])
    const path = relative(body.path)
    const root = await this.resolveTargetRoot(id, project, body.root)
    if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
    this.expireViewerIfNeeded()

    if (body.offset === 0 && body.stream === null) {
      this.clearViewer()
      const session = this.currentRowSession(id)
      if (session === undefined) throw new PreviewError('operation_restricted')
      const startGen = this.viewerGeneration
      const { grant, size } = await this.readAuthorizedViewerBytes(root, path)
      const loaded = await this.loadPreviewBytes(root, path, size, grant)
      if (loaded.kind !== 'bytes' || !matchesGrantFingerprint(loaded.bytes, grant, loaded.mtimeMs))
        throw new PreviewError('conflict')
      if (
        this.closed ||
        this.viewerGeneration !== startGen ||
        !this.rowMatchesWorkspace(id, project) ||
        this.currentRowSession(id) !== session
      )
        throw new PreviewError('session_closed')
      const expiresAt = this.now() + VIEWER_TTL_MS
      const expiry = setTimeout(() => this.clearViewer(), VIEWER_TTL_MS)
      expiry.unref()
      this.viewer = {
        kind: 'active',
        id,
        session,
        project,
        root,
        path,
        stream: randomUUID(),
        bytes: loaded.bytes,
        mimeType: grant.mimeType,
        offset: 0,
        expiresAt,
        expiry,
      }
    }

    if (this.viewer?.kind === 'resumed') {
      const pending = this.viewer
      const { resume } = pending
      if (this.closed) throw new PreviewError('session_closed')
      if (this.remoteWorkspace || this.now() >= pending.expiresAt) {
        this.clearViewer()
        throw new PreviewError('operation_restricted')
      }
      if (resume.id !== id) throw new PreviewError('operation_restricted')
      const currentSession = this.currentRowSession(id)
      if (currentSession === undefined || currentSession !== resume.session) {
        this.clearViewer()
        throw new PreviewError('operation_restricted')
      }
      let resumedProject: string
      try {
        resumedProject = this.ctx.workspace(id, resume.project)
      } catch {
        this.clearViewer()
        throw new PreviewError('operation_restricted')
      }
      if (
        resumedProject !== project ||
        !sameWorkspaceRoot(resumedProject, project) ||
        resume.path !== path ||
        body.offset !== resume.offset ||
        body.stream !== resume.stream
      ) {
        throw new PreviewError('operation_restricted')
      }
      if (
        sameWorkspaceRoot(resume.root, resume.project) ||
        sameWorkspaceRoot(resume.root, resumedProject)
      ) {
        if (root !== resumedProject || !sameWorkspaceRoot(root, resumedProject)) {
          throw new PreviewError('operation_restricted')
        }
      } else {
        if (!sameWorkspaceRoot(resume.root, root)) {
          throw new PreviewError('operation_restricted')
        }
        const resumedRoot = await this.resolveTargetRoot(id, resumedProject, resume.root)
        if (resumedRoot !== root) throw new PreviewError('operation_restricted')
      }
      if (this.closed) throw new PreviewError('session_closed')
      if (this.viewer !== pending || this.now() >= pending.expiresAt) {
        if (this.viewer === pending) this.clearViewer()
        throw new PreviewError('operation_restricted')
      }
      if (this.currentRowSession(id) !== resume.session || !this.rowMatchesWorkspace(id, project)) {
        this.clearViewer()
        throw new PreviewError('operation_restricted')
      }

      // Consume the handoff token before any host or disk read so it cannot be replayed.
      this.clearViewer()
      const materializingGen = this.viewerGeneration
      const { grant, size } = await this.readAuthorizedViewerBytes(root, path)
      if (grant.mimeType !== resume.mimeType || size !== resume.size) {
        throw new PreviewError('conflict')
      }
      const loaded = await this.loadPreviewBytes(root, path, size, grant)
      if (
        loaded.kind !== 'bytes' ||
        loaded.bytes.length !== resume.size ||
        !matchesGrantFingerprint(loaded.bytes, grant, loaded.mtimeMs)
      ) {
        throw new PreviewError('conflict')
      }
      const actualSha256 = createHash('sha256').update(loaded.bytes).digest('hex')
      if (actualSha256 !== resume.sha256) {
        throw new PreviewError('conflict')
      }
      if (
        this.closed ||
        this.viewerGeneration !== materializingGen ||
        !this.rowMatchesWorkspace(id, project) ||
        this.currentRowSession(id) !== resume.session
      ) {
        throw new PreviewError('session_closed')
      }

      const bytes = loaded.bytes
      const offset = resume.offset
      const end = Math.min(offset + VIEWER_PART_BYTES, bytes.length)
      const data = bytes.toString('base64', offset, end)
      if (end < bytes.length) {
        const expiresAt = this.now() + VIEWER_TTL_MS
        const expiry = setTimeout(() => this.clearViewer(), VIEWER_TTL_MS)
        expiry.unref()
        this.viewer = {
          kind: 'active',
          id,
          session: resume.session,
          project,
          root,
          path,
          stream: resume.stream,
          mimeType: resume.mimeType,
          bytes,
          offset: end,
          expiresAt,
          expiry,
        }
      }
      return {
        stream: resume.stream,
        offset,
        size: bytes.length,
        mimeType: resume.mimeType,
        data,
        end,
      }
    }

    const current = this.viewer
    const currentSession = this.currentRowSession(id)
    if (
      !current ||
      this.closed ||
      current.id !== id ||
      currentSession === undefined ||
      current.session !== currentSession ||
      current.project !== project ||
      current.root !== root ||
      current.path !== path ||
      current.offset !== body.offset ||
      (current.offset === 0 ? body.stream !== null : body.stream !== current.stream) ||
      !this.rowMatchesWorkspace(id, project)
    ) {
      if (
        current &&
        current.id === id &&
        (currentSession === undefined ||
          current.session !== currentSession ||
          !this.rowMatchesWorkspace(id, current.project))
      ) {
        this.clearViewer()
      }
      throw new PreviewError('operation_restricted')
    }
    const { stream, offset, mimeType, bytes } = current
    const end = Math.min(offset + VIEWER_PART_BYTES, bytes.length)
    const data = bytes.toString('base64', offset, end)
    current.offset = end
    if (end === bytes.length) this.clearViewer()
    else {
      current.expiresAt = this.now() + VIEWER_TTL_MS
      current.expiry.refresh()
    }
    return { stream, offset, size: bytes.length, mimeType, data, end }
  }

  private readonly confirmations = new Map<number, Confirmation>()
  private readonly watches = new Map<string, Set<number>>()
  private readonly watchOwners = new Map<string, Map<number, string>>()
  private readonly allowedRoots = new Map<string, Set<string>>()
  private readonly pendingUnwatch = new Set<string>()
  private readonly unwatching = new Map<string, Promise<void>>()
  private readonly readBytes: PreviewBytesReader
  private readonly readHeadTail: PreviewHeadTailReader
  private readonly allowLocalFileActions: boolean
  private readonly remoteMode: boolean
  private readonly remoteWorkspace: boolean
  private readonly revealPath: RevealLocalPath
  private readonly openPath: OpenLocalPath
  private readonly readUploadFile: UploadFileReader
  private readonly grantUploadPath?: UploadPathGranter
  private readonly editors?: LiveEditors
  private readonly reportUnwatchError: (code: SafeErrorCode) => void
  private readonly now: () => number
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    options: FilesServiceOptions = {},
  ) {
    this.allowLocalFileActions = options.allowLocalFileActions === true && options.remote !== true
    this.remoteMode =
      options.remote === true || (options.readBytes !== undefined && !this.allowLocalFileActions)
    this.remoteWorkspace = options.remote === true || ctx.remoteWorkspace === true
    this.readBytes =
      options.readBytes ??
      (this.remoteMode ? async () => ({ kind: 'unavailable' as const }) : readProjectPreviewBytes)
    this.readHeadTail =
      options.readHeadTail ??
      (this.remoteMode ? async () => ({ kind: 'unavailable' as const }) : readProjectHeadTail)
    this.revealPath = options.revealPath ?? revealLocalPath
    this.openPath = options.openPath ?? openLocalPath
    this.readUploadFile = options.readUploadFile ?? readLocalUploadBytes
    this.grantUploadPath = this.allowLocalFileActions ? options.grantUploadPath : undefined
    this.editors = this.allowLocalFileActions ? options.editors : undefined
    this.reportUnwatchError = options.onUnwatchError ?? defaultReportUnwatchError
    this.now = options.now ?? Date.now
  }

  private rowMatchesWorkspace(id: number, projectPath: string): boolean {
    try {
      return sameWorkspaceRoot(this.ctx.workspace(id, projectPath), projectPath)
    } catch {
      return false
    }
  }

  private async loadWorkspaceRoots(primaryProjectPath: string): Promise<WireWorkspaceRoot[]> {
    let projects: Project[] = []
    try {
      const listed = await this.ctx.port.request('projects.list', undefined)
      if (Array.isArray(listed)) projects = listed
    } catch (error) {
      if (portErrorCode(error) !== 'unknown_method') {
        // Fallback to single root if project catalog is temporarily unavailable.
      }
    }
    const roots = resolveWorkspaceRoots(primaryProjectPath, projects)
    const allowed = new Set<string>([primaryProjectPath])
    for (const root of roots) allowed.add(root.path)
    this.allowedRoots.set(primaryProjectPath, allowed)
    return roots
  }

  private async resolveTargetRoot(
    id: number,
    primaryProjectPath: string,
    rawRoot: unknown,
  ): Promise<string> {
    if (rawRoot === undefined || rawRoot === null) return primaryProjectPath
    if (
      typeof rawRoot !== 'string' ||
      rawRoot.length === 0 ||
      rawRoot.length > 4096 ||
      rawRoot.includes('\0')
    ) {
      throw new PreviewError('invalid_request')
    }
    if (rawRoot === primaryProjectPath) return primaryProjectPath
    let allowed = this.allowedRoots.get(primaryProjectPath)
    if (!allowed || !allowed.has(rawRoot)) {
      await this.loadWorkspaceRoots(primaryProjectPath)
      allowed = this.allowedRoots.get(primaryProjectPath)
    }
    if (this.closed) throw new PreviewError('session_closed')
    if (!this.rowMatchesWorkspace(id, primaryProjectPath) || !allowed?.has(rawRoot)) {
      throw new PreviewError('operation_restricted')
    }
    return rawRoot
  }

  private scheduleUnwatch(projectPath: string): void {
    if (this.watches.has(projectPath)) {
      this.pendingUnwatch.delete(projectPath)
      return
    }
    if (this.unwatching.has(projectPath)) {
      return
    }
    this.pendingUnwatch.add(projectPath)
    const task = this.ctx.port
      .request('files.unwatch', { projectPath })
      .then(
        () => {
          if (!this.watches.has(projectPath)) {
            this.pendingUnwatch.delete(projectPath)
          }
        },
        (error: unknown) => {
          const code = toSafeErrorCode(error, 'cleanup_failed')
          if (this.watches.has(projectPath)) {
            this.pendingUnwatch.delete(projectPath)
          } else {
            this.pendingUnwatch.add(projectPath)
          }
          this.reportUnwatchError(code)
        },
      )
      .finally(() => {
        if (this.unwatching.get(projectPath) === task) {
          this.unwatching.delete(projectPath)
        }
      })
    this.unwatching.set(projectPath, task)
  }

  private pruneWatchers(watchedPath: string): Set<number> | undefined {
    const watchers = this.watches.get(watchedPath)
    if (!watchers) return undefined
    const owners = this.watchOwners.get(watchedPath)
    for (const rowId of [...watchers]) {
      const primary = owners?.get(rowId) ?? watchedPath
      if (!this.rowMatchesWorkspace(rowId, primary)) {
        watchers.delete(rowId)
        owners?.delete(rowId)
      }
    }
    if (watchers.size === 0) {
      this.watches.delete(watchedPath)
      this.watchOwners.delete(watchedPath)
      this.scheduleUnwatch(watchedPath)
      return undefined
    }
    return watchers
  }

  private detachRowFromOtherWatches(id: number, keepPrimary: string | null): void {
    for (const [watchedPath, watchers] of [...this.watches.entries()]) {
      if (!watchers.has(id)) continue
      const owners = this.watchOwners.get(watchedPath)
      const ownerPrimary = owners?.get(id) ?? watchedPath
      if (keepPrimary !== null && ownerPrimary === keepPrimary) continue
      if (keepPrimary !== null || !this.rowMatchesWorkspace(id, ownerPrimary)) {
        watchers.delete(id)
        owners?.delete(id)
        if (watchers.size === 0) {
          this.watches.delete(watchedPath)
          this.watchOwners.delete(watchedPath)
          this.scheduleUnwatch(watchedPath)
        }
      }
    }
  }

  private projectNonMedia(
    file: Exclude<FileContent, { kind: 'media' }>,
    path: string,
    { editor = false, includeNonTextVersion = false } = {},
  ) {
    const size = validSize(file.size)
    const encoding = projectShownEncoding((file as { encoding?: unknown }).encoding)
    const encodingPart = encoding !== undefined ? { encoding } : {}
    const rawVersion =
      includeNonTextVersion &&
      'version' in file &&
      typeof (file as { version?: unknown }).version === 'string' &&
      SHA256_HEX_RE.test((file as { version: string }).version)
        ? (file as { version: string }).version
        : undefined
    if (file.kind === 'binary') {
      return {
        kind: 'binary' as const,
        size,
        ...(rawVersion !== undefined ? { version: rawVersion } : {}),
        ...encodingPart,
      }
    }
    const readLimit = fileReadLimit(path)
    if (file.kind === 'too-large' || size > readLimit) {
      const limit =
        file.kind === 'too-large' &&
        typeof file.limit === 'number' &&
        Number.isSafeInteger(file.limit) &&
        file.limit > 0
          ? file.limit
          : undefined
      return {
        kind: 'too-large' as const,
        size,
        ...(limit !== undefined ? { limit } : {}),
        ...(rawVersion !== undefined ? { version: rawVersion } : {}),
      }
    }
    const text = editor ? file.text : redactLogText(file.text)
    const redacted = !editor && (text !== file.text || text.includes(REDACTED))
    const editable = file.editable && !redacted
    const document = {
      kind: 'text' as const,
      size,
      text,
      redacted,
      version: editable ? file.version : null,
      ...encodingPart,
    }
    return editor ? editorDocument(document) : document
  }

  private async read(
    projectPath: string,
    path: string,
    options: { editor: boolean; includeNonTextVersion?: boolean },
  ) {
    if (!options.editor && sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
    const file = await this.ctx.port.request('files.read', { projectPath, path, asText: true })
    if (file.path !== path) throw new PreviewError('invalid_path')
    if (file.kind === 'media') throw new PreviewError('operation_restricted')
    return this.projectNonMedia(file, path, options)
  }

  private async probe(projectPath: string, path: string, editor: boolean) {
    try {
      const current = await this.read(projectPath, path, { editor, includeNonTextVersion: true })
      if (current.kind === 'text') {
        return {
          kind: 'text' as const,
          size: current.size,
          version: current.version,
          redacted: current.redacted,
        }
      }
      return current
    } catch (error) {
      if (isDirectoryReadError(error)) {
        return { kind: 'directory' as const }
      }
      throw error
    }
  }

  private async requestRemoteMediaRead(params: {
    projectPath: string
    path: string
    sessionId?: string
    offset?: number
    length?: number
  }): Promise<unknown> {
    const request = this.ctx.port.request as (method: string, body: unknown) => Promise<unknown>
    return await request('media.read', params)
  }

  private async readRemoteMediaBytes(
    projectPath: string,
    path: string,
    maxBytes: number,
    expected: PreviewGrantRef,
    sessionId?: string,
  ): Promise<PreviewBytesResult> {
    try {
      const chunks: Buffer[] = []
      let offset = 0
      let totalSize: number | null = null
      let mtimeMs: number | undefined
      let initialVersion: string | undefined
      const maxParts = Math.ceil(maxBytes / REMOTE_MEDIA_PART_BYTES) + 2
      for (let part = 0; part < maxParts; part += 1) {
        if (this.closed) return { kind: 'unavailable' }
        const remaining =
          totalSize === null
            ? Math.min(REMOTE_MEDIA_PART_BYTES, maxBytes)
            : Math.min(REMOTE_MEDIA_PART_BYTES, totalSize - offset)
        if (remaining <= 0) break
        const raw = await this.requestRemoteMediaRead({
          projectPath,
          path,
          ...(sessionId ? { sessionId } : {}),
          offset,
          length: remaining,
        })
        if (!raw || typeof raw !== 'object') return { kind: 'unavailable' }
        const rec = raw as Record<string, unknown>
        if (rec.kind !== 'granted') return { kind: 'unavailable' }
        const media = rec.media as Record<string, unknown> | undefined
        if (!media || typeof media !== 'object') return { kind: 'unavailable' }
        const reportedSize = validSize(media.size)
        if (reportedSize <= 0) return { kind: 'unavailable' }
        if (reportedSize > maxBytes) {
          return { kind: 'too-large', size: reportedSize }
        }
        if (reportedSize !== expected.size) {
          return { kind: 'unavailable' }
        }
        const reportedMtime =
          typeof media.mtimeMs === 'number' && Number.isFinite(media.mtimeMs)
            ? media.mtimeMs
            : undefined
        if (
          expected.mtimeMs !== undefined &&
          reportedMtime !== undefined &&
          Math.abs(reportedMtime - expected.mtimeMs) > 1
        ) {
          return { kind: 'unavailable' }
        }
        const reportedVersion = typeof media.version === 'string' ? media.version : undefined
        if (
          expected.version !== undefined &&
          reportedVersion !== undefined &&
          GRANT_VERSION_RE.test(reportedVersion) &&
          reportedVersion !== expected.version
        ) {
          return { kind: 'unavailable' }
        }
        if (totalSize === null) {
          totalSize = reportedSize
          mtimeMs = reportedMtime
          initialVersion = reportedVersion
        } else {
          if (reportedSize !== totalSize) return { kind: 'unavailable' }
          if (
            initialVersion !== undefined &&
            reportedVersion !== undefined &&
            reportedVersion !== initialVersion
          ) {
            return { kind: 'unavailable' }
          }
        }
        const buf = extractRemoteMediaBytes(rec.bytes)
        if (!buf) return { kind: 'unavailable' }
        if (buf.length === 0) break
        if (offset + buf.length > maxBytes) {
          return { kind: 'too-large', size: offset + buf.length }
        }
        chunks.push(buf)
        offset += buf.length
        if (offset >= totalSize) break
      }
      if (totalSize === null) return { kind: 'unavailable' }
      const bytes = Buffer.concat(chunks)
      if (bytes.length !== totalSize) return { kind: 'unavailable' }
      return {
        kind: 'bytes',
        bytes,
        ...(mtimeMs !== undefined ? { mtimeMs } : {}),
      }
    } catch {
      return { kind: 'unavailable' }
    }
  }

  private async readRemoteMediaHeadTail(
    projectPath: string,
    path: string,
    chunkBytes: number,
    expected: PreviewGrantRef,
    sessionId?: string,
  ): Promise<PreviewHeadTailResult> {
    try {
      const headRaw = await this.requestRemoteMediaRead({
        projectPath,
        path,
        ...(sessionId ? { sessionId } : {}),
        offset: 0,
        length: chunkBytes,
      })
      if (!headRaw || typeof headRaw !== 'object') return { kind: 'unavailable' }
      const headRec = headRaw as Record<string, unknown>
      if (headRec.kind !== 'granted') return { kind: 'unavailable' }
      const media = headRec.media as Record<string, unknown> | undefined
      if (!media || typeof media !== 'object') return { kind: 'unavailable' }
      const size = validSize(media.size)
      if (size <= 0) return { kind: 'unavailable' }
      if (size !== expected.size) return { kind: 'unavailable' }
      const headVersion = typeof media.version === 'string' ? media.version : undefined
      const head = extractRemoteMediaBytes(headRec.bytes)
      if (!head) return { kind: 'unavailable' }
      if (size <= chunkBytes) {
        return { kind: 'chunks', head, tail: head, size }
      }
      const tailOffset = Math.max(0, size - chunkBytes)
      const tailRaw = await this.requestRemoteMediaRead({
        projectPath,
        path,
        ...(sessionId ? { sessionId } : {}),
        offset: tailOffset,
        length: size - tailOffset,
      })
      if (!tailRaw || typeof tailRaw !== 'object')
        return { kind: 'chunks', head, tail: Buffer.alloc(0), size }
      const tailRec = tailRaw as Record<string, unknown>
      const tailMedia =
        tailRec.media && typeof tailRec.media === 'object'
          ? (tailRec.media as Record<string, unknown>)
          : undefined
      const tailVersion = typeof tailMedia?.version === 'string' ? tailMedia.version : undefined
      const tailSame =
        tailRec.kind === 'granted' &&
        (tailMedia === undefined || validSize(tailMedia.size) === size) &&
        (headVersion === undefined || tailVersion === undefined || tailVersion === headVersion)
      const tail = tailSame ? extractRemoteMediaBytes(tailRec.bytes) : null
      return { kind: 'chunks', head, tail: tail ?? Buffer.alloc(0), size }
    } catch {
      return { kind: 'unavailable' }
    }
  }

  private async loadPreviewBytes(
    projectPath: string,
    path: string,
    maxBytes: number,
    expected: PreviewGrantRef,
    sessionId?: string,
  ): Promise<PreviewBytesResult> {
    const localOrMock = await this.readBytes(projectPath, path, maxBytes, expected)
    if (localOrMock.kind !== 'unavailable' || !this.remoteMode) {
      return localOrMock
    }
    return await this.readRemoteMediaBytes(projectPath, path, maxBytes, expected, sessionId)
  }

  private async loadPreviewHeadTail(
    projectPath: string,
    path: string,
    chunkBytes: number,
    expected: PreviewGrantRef,
    sessionId?: string,
  ): Promise<PreviewHeadTailResult> {
    const localOrMock = await this.readHeadTail(projectPath, path, chunkBytes, expected)
    if (localOrMock.kind !== 'unavailable' || !this.remoteMode) {
      return localOrMock
    }
    return await this.readRemoteMediaHeadTail(projectPath, path, chunkBytes, expected, sessionId)
  }

  private async preview(projectPath: string, path: string, editor: boolean) {
    if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
    const file = await this.ctx.port.request('files.read', { projectPath, path, asText: false })
    if (file.path !== path) throw new PreviewError('invalid_path')
    if (file.kind !== 'media') return this.projectNonMedia(file, path, { editor })
    const { grant } = file
    if (
      !grant ||
      typeof grant !== 'object' ||
      !MEDIA_KINDS.has(grant.kind) ||
      !isMediaType(grant.mimeType)
    ) {
      throw new PreviewError('request_failed')
    }
    const size = validSize(grant.size)
    const grantWidth = optionalDimension(grant.width)
    const grantHeight = optionalDimension(grant.height)
    const grantDims =
      grantWidth !== undefined && grantHeight !== undefined
        ? { width: grantWidth, height: grantHeight }
        : {}
    if (grant.kind === 'image' && INLINE_IMAGE_TYPES.has(grant.mimeType)) {
      if (
        grant.tooLarge === true ||
        size > IMAGE_PREVIEW_LIMIT ||
        (grantWidth !== undefined &&
          grantHeight !== undefined &&
          !dimsWithinLimit(grantWidth, grantHeight))
      ) {
        return {
          kind: 'media' as const,
          mediaKind: 'image' as const,
          mimeType: grant.mimeType,
          size,
          ...grantDims,
          tooLarge: true,
          limit: IMAGE_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      const loaded = await this.loadPreviewBytes(projectPath, path, IMAGE_PREVIEW_LIMIT, {
        size,
        ...(grant.mtimeMs !== undefined ? { mtimeMs: grant.mtimeMs } : {}),
        ...(grant.version !== undefined ? { version: grant.version } : {}),
      })
      if (loaded.kind === 'too-large') {
        return {
          kind: 'media' as const,
          mediaKind: 'image' as const,
          mimeType: grant.mimeType,
          size: loaded.size,
          ...grantDims,
          tooLarge: true,
          limit: IMAGE_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      if (loaded.kind === 'bytes') {
        const fingerprintOk = matchesGrantFingerprint(
          loaded.bytes,
          {
            size,
            ...(grant.mtimeMs !== undefined ? { mtimeMs: grant.mtimeMs } : {}),
            ...(grant.version !== undefined ? { version: grant.version } : {}),
          },
          loaded.mtimeMs,
        )
        const detected = fingerprintOk ? modelImageType(loaded.bytes) : null
        if (detected === grant.mimeType) {
          const inspected = inspectImageBytes(detected, loaded.bytes)
          if (inspected.kind === 'ok') {
            return {
              kind: 'image' as const,
              mimeType: detected,
              size: loaded.bytes.length,
              width: inspected.width,
              height: inspected.height,
              data: loaded.bytes.toString('base64'),
            }
          }
          if (inspected.kind === 'too-large') {
            return {
              kind: 'media' as const,
              mediaKind: 'image' as const,
              mimeType: detected,
              size: loaded.bytes.length,
              width: inspected.width,
              height: inspected.height,
              tooLarge: true,
              limit: IMAGE_PREVIEW_LIMIT,
              reason: 'too-large' as PreviewReason,
            }
          }
          if (inspected.kind === 'animated') {
            return {
              kind: 'media' as const,
              mediaKind: 'image' as const,
              mimeType: detected,
              size: loaded.bytes.length,
              ...(inspected.width !== undefined && inspected.height !== undefined
                ? { width: inspected.width, height: inspected.height }
                : {}),
              tooLarge: false,
              reason: 'animated' as PreviewReason,
            }
          }
        }
      }
      return {
        kind: 'media' as const,
        mediaKind: 'image' as const,
        mimeType: grant.mimeType,
        size,
        ...grantDims,
        tooLarge: false,
        reason: 'unsupported' as PreviewReason,
      }
    }
    const grantRef = {
      size,
      ...(grant.mtimeMs !== undefined ? { mtimeMs: grant.mtimeMs } : {}),
      ...(grant.version !== undefined ? { version: grant.version } : {}),
    }
    if (grant.kind === 'audio' && PLAYABLE_AUDIO_TYPES.has(grant.mimeType)) {
      if (grant.tooLarge === true || size > AUDIO_PREVIEW_LIMIT) {
        return {
          kind: 'media' as const,
          mediaKind: 'audio' as const,
          mimeType: grant.mimeType,
          size,
          tooLarge: true,
          limit: AUDIO_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      const loaded = await this.loadPreviewBytes(projectPath, path, AUDIO_PREVIEW_LIMIT, grantRef)
      if (loaded.kind === 'too-large') {
        return {
          kind: 'media' as const,
          mediaKind: 'audio' as const,
          mimeType: grant.mimeType,
          size: loaded.size,
          tooLarge: true,
          limit: AUDIO_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      if (loaded.kind === 'bytes') {
        const audio = buildAudioPreview(grant.mimeType, loaded.bytes)
        if (audio) return audio
      }
      return {
        kind: 'media' as const,
        mediaKind: 'audio' as const,
        mimeType: grant.mimeType,
        size,
        tooLarge: false,
        reason: 'unsupported' as PreviewReason,
      }
    }
    if (grant.kind === 'video') {
      try {
        const probed = await this.loadPreviewHeadTail(
          projectPath,
          path,
          VIDEO_PROBE_CHUNK_BYTES,
          grantRef,
        )
        if (probed.kind === 'chunks') {
          return inspectVideoMetadata(grant.mimeType, size, probed.head, probed.tail, grantDims)
        }
      } catch {
        // Fall back to container-only video preview card when bytes are not local.
      }
      return inspectVideoMetadata(grant.mimeType, size, Buffer.alloc(0), Buffer.alloc(0), grantDims)
    }
    if (grant.kind === 'document' && grant.mimeType === 'application/pdf') {
      if (grant.tooLarge === true || size > PDF_PREVIEW_LIMIT) {
        return {
          kind: 'media' as const,
          mediaKind: 'document' as const,
          mimeType: grant.mimeType,
          size,
          tooLarge: true,
          limit: PDF_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      const loaded = await this.loadPreviewBytes(projectPath, path, PDF_PREVIEW_LIMIT, grantRef)
      if (loaded.kind === 'too-large') {
        return {
          kind: 'media' as const,
          mediaKind: 'document' as const,
          mimeType: grant.mimeType,
          size: loaded.size,
          tooLarge: true,
          limit: PDF_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      if (loaded.kind === 'bytes') {
        const pdf = await extractPdfPreview(loaded.bytes)
        if (pdf) return pdf
      }
      return {
        kind: 'media' as const,
        mediaKind: 'document' as const,
        mimeType: grant.mimeType,
        size,
        tooLarge: false,
        reason: 'unsupported' as PreviewReason,
      }
    }
    if (
      grant.kind === 'document' &&
      (grant.mimeType === DOCX_TYPE || grant.mimeType === XLSX_TYPE || grant.mimeType === PPTX_TYPE)
    ) {
      if (grant.tooLarge === true || size > OFFICE_PREVIEW_LIMIT) {
        return {
          kind: 'media' as const,
          mediaKind: 'document' as const,
          mimeType: grant.mimeType,
          size,
          tooLarge: true,
          limit: OFFICE_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      const loaded = await this.loadPreviewBytes(projectPath, path, OFFICE_PREVIEW_LIMIT, grantRef)
      if (loaded.kind === 'too-large') {
        return {
          kind: 'media' as const,
          mediaKind: 'document' as const,
          mimeType: grant.mimeType,
          size: loaded.size,
          tooLarge: true,
          limit: OFFICE_PREVIEW_LIMIT,
          reason: 'too-large' as PreviewReason,
        }
      }
      if (loaded.kind === 'bytes') {
        const office = await extractOfficePreview(grant.mimeType, loaded.bytes)
        if (office) return office
      }
      return {
        kind: 'media' as const,
        mediaKind: 'document' as const,
        mimeType: grant.mimeType,
        size,
        tooLarge: false,
        reason: 'unsupported' as PreviewReason,
      }
    }
    return {
      kind: 'media' as const,
      mediaKind: grant.kind,
      mimeType: grant.mimeType,
      size,
      ...grantDims,
      tooLarge: Boolean(grant.tooLarge),
      reason: (grant.tooLarge ? 'too-large' : 'unsupported') as PreviewReason,
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('session_closed')
    if (
      !Number.isSafeInteger(id) ||
      id < 0 ||
      !Number.isSafeInteger(token) ||
      token <= 0 ||
      !data ||
      typeof data !== 'object' ||
      Array.isArray(data)
    )
      throw new PreviewError('invalid_request')
    const body = data as Record<string, unknown>
    const { port } = this.ctx
    try {
      const projectPath = this.ctx.workspace(id, body.project)
      switch (body.action) {
        case 'launcher': {
          fields(body)
          const target = { projectPath, watcher: `gpui-launcher-${token}` }
          const checkOwner = () => {
            if (this.closed || !this.rowMatchesWorkspace(id, projectPath))
              throw new PreviewError('operation_restricted')
          }
          // git.status retains a watcher. Never borrow the Git tab's watcher or selection.
          const status = await port
            .request('git.status', target)
            .finally(() => port.request('git.unwatch', target))
          checkOwner()
          if (status.stale) throw new PreviewError('request_failed')
          const branch =
            status.repo && safeDisplayText(status.head.branch ?? status.head.oid?.slice(0, 7), 256)
          const clean = !!status.repo && changedFileCount(status.changes) === 0
          const changes = []
          if (status.repo && !clean) {
            const root = stripHostPrefix(status.repo.root)
            const paths = WINDOWS_ROOT_PATH_RE.test(root) ? nodePath.win32 : nodePath.posix
            const relativeDir = paths
              .relative(root, stripHostPrefix(projectPath))
              .replaceAll('\\', '/')
            if (relativeDir && !safePath(relativeDir))
              throw new PreviewError('operation_restricted')
            const prefix = relativeDir ? relativeDir + '/' : ''
            const files = await port.request('git.changes', { projectPath })
            checkOwner()
            for (const file of files) {
              if (!safePath(file.path) || !file.path.startsWith(prefix)) continue
              const path = file.path.slice(prefix.length)
              if (!safePath(path)) continue
              const entry = projectChanges([{ ...file, path }]).files[0]
              if (entry) changes.push({ ...entry, oldPath: null })
              if (changes.length === 4) break
            }
          }
          const roots = changes.length
            ? []
            : launcherRoots(await port.request('files.list', { projectPath }))
          checkOwner()
          return { branch: branch ? redactLogText(branch) : null, clean, changes, roots }
        }
        case 'roots': {
          fields(body)
          const roots = await this.loadWorkspaceRoots(projectPath)
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          return { roots }
        }
        case 'list': {
          optionalFields(body, [], ['known', 'root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          let known: string | undefined
          if (Object.hasOwn(body, 'known') && body.known !== undefined) {
            if (typeof body.known !== 'string' || !DIGEST_RE.test(body.known)) {
              throw new PreviewError('invalid_request')
            }
            known = body.known
          }
          const inflightUnwatch = this.unwatching.get(targetRoot)
          if (inflightUnwatch) {
            await inflightUnwatch
            if (this.closed) throw new PreviewError('session_closed')
            if (!this.rowMatchesWorkspace(id, projectPath)) {
              throw new PreviewError('operation_restricted')
            }
          }
          const startedWatch = !this.watches.has(targetRoot)
          if (startedWatch) {
            await port.request('files.watch', { projectPath: targetRoot })
          }
          if (this.closed) {
            if (startedWatch && !this.watches.has(targetRoot)) this.scheduleUnwatch(targetRoot)
            throw new PreviewError('session_closed')
          }
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            if (startedWatch && !this.watches.has(targetRoot)) this.scheduleUnwatch(targetRoot)
            throw new PreviewError('operation_restricted')
          }
          this.pendingUnwatch.delete(targetRoot)
          let watchers = this.watches.get(targetRoot)
          if (!watchers) {
            watchers = new Set()
            this.watches.set(targetRoot, watchers)
          }
          let owners = this.watchOwners.get(targetRoot)
          if (!owners) {
            owners = new Map()
            this.watchOwners.set(targetRoot, owners)
          }
          watchers.delete(id)
          watchers.add(id)
          owners.set(id, projectPath)
          this.detachRowFromOtherWatches(id, projectPath)
          const list = await port.request('files.list', {
            projectPath: targetRoot,
            ...(known !== undefined ? { known } : {}),
          })
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            this.pruneWatchers(targetRoot)
            throw new PreviewError('operation_restricted')
          }
          return listing(list)
        }
        case 'folder': {
          optionalFields(body, ['path'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          const list = await port.request('files.listFolder', { projectPath: targetRoot, path })
          return listing({ ...list, paths: list.files })
        }
        case 'stat': {
          optionalFields(body, ['path'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          const result = await port.request('files.stat', { projectPath: targetRoot, path })
          if (result === null) return null
          if (
            !result ||
            typeof result !== 'object' ||
            (result.kind !== 'file' && result.kind !== 'folder') ||
            !safePath(result.path)
          ) {
            throw new PreviewError('request_failed')
          }
          return { kind: result.kind, path: result.path }
        }
        case 'statOutside': {
          fields(body, 'path')
          if (!safeOutsidePath(body.path)) return null
          try {
            const raw = await port.request('files.statOutside', {
              projectPath,
              path: body.path,
            })
            if (raw === null) return null
            if (!raw || typeof raw !== 'object') throw new PreviewError('request_failed')
            const resolvedPath = safeDisplayText(raw.path)
            if ((raw.kind !== 'file' && raw.kind !== 'folder') || resolvedPath === null) {
              throw new PreviewError('request_failed')
            }
            return { kind: raw.kind, path: resolvedPath }
          } catch (error) {
            if (portErrorCode(error) === 'unknown_method') return null
            throw error
          }
        }
        case 'linkTarget': {
          optionalFields(body, ['path'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          try {
            const raw = await port.request('files.linkTarget', {
              projectPath: targetRoot,
              path,
            })
            return projectLinkTarget(raw)
          } catch (error) {
            if (portErrorCode(error) === 'unknown_method') return null
            throw error
          }
        }
        case 'setEncoding': {
          optionalFields(body, ['path', 'encoding'], ['repository', 'root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
          const encoding = body.encoding
          if (encoding !== null && !isTextEncoding(encoding)) {
            throw new PreviewError('invalid_request')
          }
          let repository = false
          if (Object.hasOwn(body, 'repository')) {
            if (typeof body.repository !== 'boolean') throw new PreviewError('invalid_request')
            repository = body.repository
          }
          await port.request('files.setEncoding', {
            projectPath: targetRoot,
            path,
            encoding,
            ...(repository ? { repository: true } : {}),
          })
          return null
        }
        case 'read': {
          const editor = editorRequest(body, ['path'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          return await this.read(targetRoot, relative(body.path), { editor })
        }
        case 'probe': {
          const editor = editorRequest(body, ['path'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const result = await this.probe(targetRoot, relative(body.path), editor)
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          return result
        }
        case 'viewerPart':
          return await this.viewerPart(id, projectPath, body)
        case 'preview': {
          const editor = editorRequest(body, ['path'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          return await this.preview(targetRoot, relative(body.path), editor)
        }
        case 'search': {
          optionalFields(body, ['query'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const query = checkedSearchQuery(body.query)
          return projectSearch(
            await port.request('files.search', { projectPath: targetRoot, query }),
          )
        }
        case 'write': {
          const editor = editorRequest(body, ['path', 'version', 'text'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          const { version } = body
          if (typeof version !== 'string' || !SHA256_HEX_RE.test(version))
            throw new PreviewError('invalid_request')
          const text = (editor ? documentText : checkedText)(body.text, fileReadLimit(path))
          // Recheck editability and the disk version. The host checks again under lock.
          const current = await this.read(targetRoot, path, { editor, includeNonTextVersion: true })
          if (current.kind === 'text') {
            if (!current.version) throw new PreviewError('operation_restricted')
            if (current.version !== version) throw new PreviewError('conflict')
          } else {
            const diskVersion = 'version' in current ? current.version : undefined
            if (!diskVersion) throw new PreviewError('operation_restricted')
            if (diskVersion !== version) throw new PreviewError('conflict')
          }
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const saved = await port.request('files.write', {
            projectPath: targetRoot,
            path,
            version,
            text,
          })
          return { size: saved.size, version: saved.version }
        }
        case 'saveCopy': {
          const editor = editorRequest(body, ['path', 'text'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          if (!editor && sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
          const text = (editor ? documentText : checkedText)(body.text, fileReadLimit(path))
          const slash = path.lastIndexOf('/')
          const folder = slash < 0 ? '' : path.slice(0, slash)
          const baseName = slash < 0 ? path : path.slice(slash + 1)
          const targetPlatform = inferTargetPlatform(targetRoot, this.allowLocalFileActions)
          const bytes = new TextEncoder().encode(text)
          const size = bytes.byteLength
          const version = createHash('sha256').update(bytes).digest('hex')
          for (let n = 1; n <= MAX_SAVE_COPY_ATTEMPTS; n += 1) {
            const copyName = copyFileName(baseName, n, false, targetPlatform)
            if (copyName === null) throw new PreviewError('invalid_path')
            const candidate = folder === '' ? copyName : `${folder}/${copyName}`
            if (!safePath(candidate) || (!editor && sensitiveFile.test(candidate))) {
              throw new PreviewError('operation_restricted')
            }
            if (this.closed) throw new PreviewError('session_closed')
            if (!this.rowMatchesWorkspace(id, projectPath)) {
              throw new PreviewError('operation_restricted')
            }
            try {
              // The upload path creates exclusively and removes a partial file on write failure.
              await port.request('files.upload', {
                projectPath: targetRoot,
                path: candidate,
                source: { bytes: bytes.buffer },
                replace: false,
              })
              return { path: candidate, size, version }
            } catch (error) {
              if (portErrorCode(error) === 'conflict') continue
              throw error
            }
          }
          throw new PreviewError('conflict')
        }
        case 'create': {
          optionalFields(body, ['path', 'kind'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          const { kind } = body
          if (kind !== 'file' && kind !== 'folder') throw new PreviewError('invalid_request')
          await port.request('files.create', { projectPath: targetRoot, path, kind })
          return null
        }
        case 'rename': {
          optionalFields(body, ['from', 'to'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const from = relative(body.from)
          const to = relative(body.to)
          if (from === to || to.startsWith(from + '/')) throw new PreviewError('invalid_path')
          await port.request('files.rename', { projectPath: targetRoot, from, to })
          return null
        }
        case 'move': {
          optionalFields(body, ['paths', 'folder'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const folder = optionalFolder(body.folder)
          if (
            !Array.isArray(body.paths) ||
            body.paths.length === 0 ||
            body.paths.length > MAX_COPY_PATHS
          ) {
            throw new PreviewError('invalid_request')
          }
          const validated = body.paths.map((item) => relative(item))
          const paths = outermostPaths(validated)
          const targetPlatform = inferTargetPlatform(targetRoot, this.allowLocalFileActions)
          if (findSelfContainedBatchTarget(paths, folder, targetPlatform) !== null) {
            throw new PreviewError('invalid_path')
          }
          if (findDuplicateBatchMoveTarget(paths, folder, targetPlatform) !== null) {
            throw new PreviewError('conflict')
          }
          try {
            const moved = await port.request('files.move', {
              projectPath: targetRoot,
              paths,
              folder,
            })
            if (!Array.isArray(moved) || !moved.every((item) => safePath(item))) {
              throw new PreviewError('request_failed')
            }
            return { paths: moved }
          } catch (error) {
            if (portErrorCode(error) !== 'unknown_method') throw error
            // Sequential renames on an older host could strand part of a batch.
            if (paths.length !== 1) throw new PreviewError('unsupported_version')
            const from = paths[0]
            const name = from.slice(from.lastIndexOf('/') + 1)
            const to = folder === '' ? name : `${folder}/${name}`
            if (to === from) return { paths: [] }
            await port.request('files.rename', { projectPath: targetRoot, from, to })
            return { paths: [to] }
          }
        }
        case 'copy': {
          optionalFields(body, ['paths', 'folder'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const folder = optionalFolder(body.folder)
          if (
            !Array.isArray(body.paths) ||
            body.paths.length === 0 ||
            body.paths.length > MAX_COPY_PATHS
          ) {
            throw new PreviewError('invalid_request')
          }
          const validated = body.paths.map((item) => relative(item))
          const paths = outermostPaths(validated)
          if (paths.some((src) => folder === src || folder.startsWith(src + '/'))) {
            throw new PreviewError('invalid_path')
          }
          const copies = await port.request('files.copy', {
            projectPath: targetRoot,
            paths,
            folder,
          })
          if (!Array.isArray(copies) || !copies.every((item) => safePath(item))) {
            throw new PreviewError('request_failed')
          }
          return { paths: copies }
        }
        case 'upload': {
          optionalFields(body, ['folder', 'name'], ['replace', 'dataBase64', 'localPath', 'root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const folder = optionalFolder(body.folder)
          const name = relative(body.name)
          if (name.includes('/')) throw new PreviewError('invalid_path')
          const targetPath = folder === '' ? name : relative(`${folder}/${name}`)
          let replace = false
          if (Object.hasOwn(body, 'replace')) {
            if (typeof body.replace !== 'boolean') throw new PreviewError('invalid_request')
            replace = body.replace
          }
          const hasBytes = Object.hasOwn(body, 'dataBase64')
          const hasLocal = Object.hasOwn(body, 'localPath')
          if (hasBytes === hasLocal) throw new PreviewError('invalid_request')
          if (hasLocal) {
            if (!this.allowLocalFileActions) throw new PreviewError('operation_restricted')
            if (typeof body.localPath !== 'string') throw new PreviewError('invalid_path')
            if (this.grantUploadPath) {
              const validLocal = validateLocalActionPath(body.localPath, platform)
              if (!validLocal) throw new PreviewError('invalid_path')
              const granted = await this.grantUploadPath(validLocal)
              if (this.closed) throw new PreviewError('session_closed')
              if (!this.rowMatchesWorkspace(id, projectPath)) {
                throw new PreviewError('operation_restricted')
              }
              await port.request('files.upload', {
                projectPath: targetRoot,
                path: targetPath,
                source: { grantId: granted.grantId },
                replace,
              })
              return { path: targetPath, size: granted.isDirectory ? 0 : granted.size }
            }
          }
          const bytes = hasBytes
            ? decodeBoundedBase64(body.dataBase64, ATTACHMENT_BYTES)
            : await this.readUploadFile(body.localPath as string, ATTACHMENT_BYTES)
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const ab = bytes.buffer.slice(
            bytes.byteOffset,
            bytes.byteOffset + bytes.byteLength,
          ) as ArrayBuffer
          await port.request('files.upload', {
            projectPath: targetRoot,
            path: targetPath,
            source: { bytes: ab },
            replace,
          })
          return { path: targetPath, size: bytes.length }
        }
        case 'editorsList': {
          fields(body)
          if (!this.allowLocalFileActions || !this.editors) {
            throw new PreviewError('operation_restricted')
          }
          return await this.editors.list()
        }
        case 'editorsOpen': {
          optionalFields(body, ['editorId', 'path'], ['root'])
          if (!this.allowLocalFileActions || !this.editors) {
            throw new PreviewError('operation_restricted')
          }
          if (typeof body.editorId !== 'string' || body.editorId.length === 0) {
            throw new PreviewError('invalid_request')
          }
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const rawPath = optionalFolder(body.path)
          const target =
            rawPath === ''
              ? await realpath(targetRoot)
              : (
                  await resolveProjectEntry(targetRoot, rawPath, {
                    allowDirectory: true,
                    blockSensitive: true,
                  })
                ).target
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          try {
            return await this.editors.open(body.editorId, target)
          } catch {
            throw new PreviewError('request_failed')
          }
        }
        case 'editorsChoose': {
          optionalFields(body, ['programPath', 'path'], ['root'])
          if (!this.allowLocalFileActions || !this.editors) {
            throw new PreviewError('operation_restricted')
          }
          const programPath = validateLocalActionPath(body.programPath, platform)
          if (!programPath) throw new PreviewError('invalid_path')
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const rawPath = optionalFolder(body.path)
          const target =
            rawPath === ''
              ? await realpath(targetRoot)
              : (
                  await resolveProjectEntry(targetRoot, rawPath, {
                    allowDirectory: true,
                    blockSensitive: true,
                  })
                ).target
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          try {
            return await this.editors.chooseApp(programPath, target)
          } catch {
            throw new PreviewError('request_failed')
          }
        }
        case 'prepareDelete': {
          const hasPermanently = Object.hasOwn(body, 'permanently')
          if (hasPermanently) {
            fields(body, 'path', 'permanently')
          } else {
            fields(body, 'path')
          }
          const path = relative(body.path)
          let permanently = true
          if (hasPermanently) {
            if (typeof body.permanently !== 'boolean') {
              throw new PreviewError('invalid_request')
            }
            permanently = body.permanently
          }
          if (!permanently && !this.allowLocalFileActions) {
            throw new PreviewError('operation_restricted')
          }
          const nonce = randomUUID()
          this.confirmations.set(id, {
            projectPath,
            path,
            permanently,
            nonce,
            expires: Date.now() + 60_000,
          })
          return { nonce }
        }
        case 'delete': {
          // Upstream-aligned single-confirmation batch delete (no prepareDelete round-trip).
          if (Object.hasOwn(body, 'paths')) {
            optionalFields(body, ['paths', 'permanently', 'confirmed'], ['root'])
            const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
            if (body.confirmed !== true) throw new PreviewError('operation_restricted')
            const { permanently } = body
            if (typeof permanently !== 'boolean') throw new PreviewError('invalid_request')
            if (
              !Array.isArray(body.paths) ||
              body.paths.length === 0 ||
              body.paths.length > MAX_DELETE_PATHS
            ) {
              throw new PreviewError('invalid_request')
            }
            const paths = outermostPaths(body.paths.map((item) => relative(item)))
            if (this.closed) throw new PreviewError('session_closed')
            if (!this.rowMatchesWorkspace(id, projectPath)) {
              throw new PreviewError('operation_restricted')
            }
            try {
              await port.request('files.delete', { projectPath: targetRoot, paths, permanently })
              return { status: 'done' as const, paths }
            } catch (error) {
              const code = portErrorCode(error)
              if (!permanently && (code === 'unavailable' || code === 'operation_restricted')) {
                return { status: 'no-trash' as const, paths }
              }
              throw error
            }
          }
          // Legacy prepareDelete + nonce confirmation flow preserved for existing callers.
          fields(body, 'path', 'nonce', 'permanently')
          const path = relative(body.path)
          const { nonce, permanently } = body
          if (typeof permanently !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          const prompt = this.confirmations.get(id)
          this.confirmations.delete(id)
          if (
            !prompt ||
            typeof nonce !== 'string' ||
            prompt.projectPath !== projectPath ||
            prompt.path !== path ||
            prompt.permanently !== permanently ||
            prompt.nonce !== nonce ||
            prompt.expires <= Date.now() ||
            (!permanently && !this.allowLocalFileActions)
          ) {
            throw new PreviewError('operation_restricted')
          }
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          // Trash mode (permanently: false) runs only on local runtimes and delegates
          // through files.delete -> host:trash-call. Never escalate failures to permanent removal.
          await port.request('files.delete', { projectPath, paths: [path], permanently })
          return null
        }
        case 'changes': {
          optionalFields(body, [], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const changed = await port.request('git.changes', { projectPath: targetRoot })
          return projectChanges(changed)
        }
        case 'diff': {
          optionalFields(body, ['path'], ['oldPath', 'ref', 'root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
          let oldPath: string | null = null
          if (Object.hasOwn(body, 'oldPath') && body.oldPath !== null) {
            oldPath = relative(body.oldPath)
            if (sensitiveFile.test(oldPath)) throw new PreviewError('operation_restricted')
          }
          let ref: string | null = null
          if (Object.hasOwn(body, 'ref') && body.ref !== null) {
            if (typeof body.ref !== 'string' || !GIT_REF_RE.test(body.ref)) {
              throw new PreviewError('invalid_request')
            }
            ref = body.ref
          }
          const diff = await port.request('git.fileDiff', {
            projectPath: targetRoot,
            path,
            oldPath,
            ref,
          })
          if (!diff || typeof diff !== 'object' || diff.path !== path) {
            throw new PreviewError('request_failed')
          }
          const view = await buildFileDiffView(diff, path, oldPath, ref)
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          return view
        }
        case 'fileHistory': {
          optionalFields(body, ['path'], ['limit', 'skip', 'root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
          let limit = DEFAULT_FILE_HISTORY_LIMIT
          if (Object.hasOwn(body, 'limit') && body.limit !== undefined) {
            if (
              typeof body.limit !== 'number' ||
              !Number.isSafeInteger(body.limit) ||
              body.limit < 1 ||
              body.limit > MAX_FILE_HISTORY_LIMIT
            ) {
              throw new PreviewError('invalid_request')
            }
            limit = body.limit
          }
          let skip = 0
          if (Object.hasOwn(body, 'skip') && body.skip !== undefined) {
            if (
              typeof body.skip !== 'number' ||
              !Number.isSafeInteger(body.skip) ||
              body.skip < 0 ||
              body.skip > MAX_FILE_HISTORY_SKIP
            ) {
              throw new PreviewError('invalid_request')
            }
            skip = body.skip
          }
          const scanLimit = Math.min(40, Math.max(limit * 3, 20))
          let page: { commits: readonly { oid: string }[]; hasMore?: boolean }
          try {
            page = await port.request('git.graph', {
              projectPath: targetRoot,
              limit: scanLimit,
              skip,
            })
          } catch (error) {
            const code = portErrorCode(error)
            if (
              code === 'unknown_method' ||
              code === 'not_a_repo' ||
              code === 'not_found' ||
              code === 'request_failed'
            ) {
              return { commits: [], nextSkip: skip, hasMore: false, isRepo: false }
            }
            throw error
          }
          const graphCommits = Array.isArray(page?.commits) ? page.commits : []
          const commits: {
            oid: string
            shortOid: string
            subject: string
            authorName: string
            authoredAt: number
            status: string
            path: string
            oldPath: string | null
            insertions: number | null
            deletions: number | null
          }[] = []
          let trackedPath = path
          let consumed = 0
          for (
            let offset = 0;
            offset < graphCommits.length && commits.length < limit;
            offset += FILE_HISTORY_BATCH_CONCURRENCY
          ) {
            if (this.closed) throw new PreviewError('session_closed')
            if (!this.rowMatchesWorkspace(id, projectPath)) {
              throw new PreviewError('operation_restricted')
            }
            const slice = graphCommits.slice(offset, offset + FILE_HISTORY_BATCH_CONCURRENCY)
            const detailsList = await Promise.all(
              slice.map((entry) =>
                typeof entry?.oid === 'string' && GIT_REF_RE.test(entry.oid)
                  ? port
                      .request('git.commit', { projectPath: targetRoot, oid: entry.oid })
                      .catch(() => null)
                  : Promise.resolve(null),
              ),
            )
            for (const details of detailsList) {
              consumed += 1
              if (!details || !Array.isArray(details.files)) continue
              const matched = details.files.find(
                (file) =>
                  file &&
                  typeof file.path === 'string' &&
                  (file.path === trackedPath || file.oldPath === trackedPath),
              )
              if (!matched || !safePath(matched.path)) continue
              const oldPath =
                typeof matched.oldPath === 'string' && safePath(matched.oldPath)
                  ? matched.oldPath
                  : null
              const status = isChangeStatus(matched.status) ? matched.status : 'modified'
              const oid = typeof details.oid === 'string' ? details.oid : ''
              if (!GIT_REF_RE.test(oid)) continue
              commits.push({
                oid,
                shortOid: oid.slice(0, 7),
                subject: redactLogText(safeDisplayText(details.subject, 512) ?? '(no subject)'),
                authorName: redactLogText(safeDisplayText(details.authorName, 160) ?? 'Unknown'),
                authoredAt:
                  typeof details.authoredAt === 'number' && Number.isFinite(details.authoredAt)
                    ? details.authoredAt
                    : 0,
                status,
                path: matched.path,
                oldPath,
                insertions:
                  typeof matched.insertions === 'number' &&
                  Number.isSafeInteger(matched.insertions) &&
                  matched.insertions >= 0
                    ? matched.insertions
                    : null,
                deletions:
                  typeof matched.deletions === 'number' &&
                  Number.isSafeInteger(matched.deletions) &&
                  matched.deletions >= 0
                    ? matched.deletions
                    : null,
              })
              if (oldPath !== null && matched.path === trackedPath) {
                trackedPath = oldPath
              }
              if (commits.length >= limit) break
            }
          }
          const nextSkip = skip + consumed
          const hasMore = consumed < graphCommits.length || Boolean(page?.hasMore)
          return { commits, nextSkip, hasMore, isRepo: true }
        }
        case 'reveal': {
          optionalFields(body, ['path'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          if (!this.allowLocalFileActions) {
            throw new PreviewError('operation_restricted')
          }
          const resolved = await resolveProjectEntry(targetRoot, path, {
            allowDirectory: true,
            blockSensitive: false,
          })
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const ok = await this.revealPath(resolved.target, resolved.isDirectory)
          if (ok !== true) throw new PreviewError('request_failed')
          return null
        }
        case 'open': {
          optionalFields(body, ['path'], ['root'])
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const path = relative(body.path)
          if (!this.allowLocalFileActions) {
            throw new PreviewError('operation_restricted')
          }
          const resolved = await resolveProjectEntry(targetRoot, path, {
            allowDirectory: false,
            blockSensitive: true,
          })
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const ok = await this.openPath(resolved.target)
          if (ok !== true) throw new PreviewError('request_failed')
          return null
        }
        case 'htmlPreview': {
          fields(body, 'path')
          const path = relative(body.path)
          if (!isHtmlPath(path) || sensitiveFile.test(path)) {
            throw new PreviewError('operation_restricted')
          }
          if (typeof this.ctx.session !== 'function') {
            throw new PreviewError('operation_restricted')
          }
          const sessionId = this.ctx.session(id)
          if (typeof sessionId !== 'string' || sessionId.length === 0) {
            throw new PreviewError('operation_restricted')
          }
          const url = await port.request('files.preview', { sessionId, path })
          if (typeof url !== 'string' || !LOOPBACK_PREVIEW_URL_RE.test(url)) {
            throw new PreviewError('request_failed')
          }
          return { url }
        }
        case 'agentFolder': {
          fields(body)
          if (typeof this.ctx.session !== 'function') {
            return { folder: null }
          }
          const sessionId = this.ctx.session(id)
          if (typeof sessionId !== 'string' || sessionId.length === 0) {
            return { folder: null }
          }
          try {
            const folder = await port.request('files.agentFolder', { sessionId })
            if (folder === null) return { folder: null }
            if (!safeOutsidePath(folder)) throw new PreviewError('request_failed')
            return { folder }
          } catch (error) {
            if (portErrorCode(error) === 'unknown_method') return { folder: null }
            throw error
          }
        }
        case 'readAgentFile': {
          fields(body, 'path')
          if (!safeOutsidePath(body.path)) throw new PreviewError('invalid_path')
          if (typeof this.ctx.session !== 'function') {
            throw new PreviewError('operation_restricted')
          }
          const sessionId = this.ctx.session(id)
          if (typeof sessionId !== 'string' || sessionId.length === 0) {
            throw new PreviewError('operation_restricted')
          }
          const file = await port.request('files.readAgentFile', {
            sessionId,
            path: body.path,
          })
          if (file.kind === 'media') throw new PreviewError('operation_restricted')
          const projected = this.projectNonMedia(file, body.path)
          // Agent files are strictly read-only.
          if (projected.kind === 'text') {
            return { ...projected, version: null }
          }
          return projected
        }
        case 'revealOutside': {
          fields(body, 'path')
          if (!this.allowLocalFileActions) {
            throw new PreviewError('operation_restricted')
          }
          if (!safeOutsidePath(body.path)) throw new PreviewError('invalid_path')
          const stat = await port.request('files.statOutside', {
            projectPath,
            path: body.path,
          })
          if (!stat) throw new PreviewError('not_found')
          const valid = validateLocalActionPath(stat.path, platform)
          if (!valid) throw new PreviewError('operation_restricted')
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const ok = await this.revealPath(valid, stat.kind === 'folder')
          if (ok !== true) throw new PreviewError('request_failed')
          return null
        }
        case 'openOutside': {
          fields(body, 'path')
          if (!this.allowLocalFileActions) {
            throw new PreviewError('operation_restricted')
          }
          if (!safeOutsidePath(body.path)) throw new PreviewError('invalid_path')
          const stat = await port.request('files.statOutside', {
            projectPath,
            path: body.path,
          })
          if (!stat) throw new PreviewError('not_found')
          if (stat.kind !== 'file') throw new PreviewError('operation_restricted')
          const normalized = stat.path.replace(/\\/g, '/')
          if (sensitiveFile.test(normalized)) throw new PreviewError('operation_restricted')
          const valid = validateLocalActionPath(stat.path, platform)
          if (!valid) throw new PreviewError('operation_restricted')
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const ok = await this.openPath(valid)
          if (ok !== true) throw new PreviewError('request_failed')
          return null
        }
        case 'mediaOpen': {
          fields(body, 'path')
          const rawPath = body.path
          if (typeof rawPath !== 'string' || (!safePath(rawPath) && !safeOutsidePath(rawPath))) {
            throw new PreviewError('invalid_path')
          }
          if (typeof this.ctx.session !== 'function') {
            throw new PreviewError('operation_restricted')
          }
          const sessionId = this.ctx.session(id)
          if (typeof sessionId !== 'string' || sessionId.length === 0) {
            throw new PreviewError('operation_restricted')
          }
          let grant: MediaGrant | null = null
          if (this.remoteMode) {
            // Remote devices cannot call main-only `media.open`; authorize via `media.read` probe.
            const probe = await this.requestRemoteMediaRead({
              projectPath,
              path: rawPath,
              sessionId,
              offset: 0,
              length: 0,
            })
            if (!probe || typeof probe !== 'object') {
              throw new PreviewError('request_failed')
            }
            const rec = probe as Record<string, unknown>
            if (rec.kind === 'not_found' || rec.kind === 'forbidden' || rec.kind === 'not_media') {
              return { status: rec.kind }
            }
            if (rec.kind !== 'granted' || !rec.media || typeof rec.media !== 'object') {
              throw new PreviewError('request_failed')
            }
            const media = rec.media as Record<string, unknown>
            if (!MEDIA_KINDS.has(media.kind as MediaKind) || !isMediaType(media.mimeType)) {
              throw new PreviewError('request_failed')
            }
            const mSize = validSize(media.size)
            const mWidth = optionalDimension(media.width)
            const mHeight = optionalDimension(media.height)
            grant = {
              url: '',
              kind: media.kind as MediaKind,
              mimeType: media.mimeType,
              size: mSize,
              ...(mWidth !== undefined && mHeight !== undefined
                ? { width: mWidth, height: mHeight }
                : {}),
              ...(typeof media.mtimeMs === 'number' && Number.isFinite(media.mtimeMs)
                ? { mtimeMs: media.mtimeMs }
                : {}),
              ...(typeof media.version === 'string' ? { version: media.version } : {}),
            }
          } else {
            const outcome = await port.request('media.open', {
              projectPath,
              path: rawPath,
              sessionId,
            })
            if (!outcome || typeof outcome !== 'object') {
              throw new PreviewError('request_failed')
            }
            if (
              outcome.kind === 'not_found' ||
              outcome.kind === 'forbidden' ||
              outcome.kind === 'not_media'
            ) {
              return { status: outcome.kind }
            }
            if (outcome.kind !== 'granted') {
              throw new PreviewError('request_failed')
            }
            grant = outcome.grant
          }
          if (
            !grant ||
            typeof grant !== 'object' ||
            !MEDIA_KINDS.has(grant.kind) ||
            !isMediaType(grant.mimeType)
          ) {
            throw new PreviewError('request_failed')
          }
          const size = validSize(grant.size)
          const grantWidth = optionalDimension(grant.width)
          const grantHeight = optionalDimension(grant.height)
          const grantDims =
            grantWidth !== undefined && grantHeight !== undefined
              ? { width: grantWidth, height: grantHeight }
              : {}
          let preview: unknown = null
          // Produce verified inline previews for project files (and remote authorized media via media.read).
          const canLoadInline =
            (safePath(rawPath) && !sensitiveFile.test(rawPath)) ||
            (this.remoteMode &&
              safeOutsidePath(rawPath) &&
              !sensitiveFile.test(rawPath.replace(/\\/g, '/')))
          if (canLoadInline) {
            const grantRef = {
              size,
              ...(grant.mtimeMs !== undefined ? { mtimeMs: grant.mtimeMs } : {}),
              ...(grant.version !== undefined ? { version: grant.version } : {}),
            }
            if (
              grant.kind === 'image' &&
              INLINE_IMAGE_TYPES.has(grant.mimeType) &&
              grant.tooLarge !== true &&
              size <= IMAGE_PREVIEW_LIMIT
            ) {
              const loaded = await this.loadPreviewBytes(
                projectPath,
                rawPath,
                IMAGE_PREVIEW_LIMIT,
                grantRef,
                sessionId,
              )
              if (loaded.kind === 'bytes') {
                const fingerprintOk = matchesGrantFingerprint(
                  loaded.bytes,
                  grantRef,
                  loaded.mtimeMs,
                )
                const detected = fingerprintOk ? modelImageType(loaded.bytes) : null
                if (detected === grant.mimeType) {
                  const inspected = inspectImageBytes(detected, loaded.bytes)
                  if (inspected.kind === 'ok') {
                    preview = {
                      kind: 'image',
                      mimeType: detected,
                      size: loaded.bytes.length,
                      width: inspected.width,
                      height: inspected.height,
                      data: loaded.bytes.toString('base64'),
                    }
                  }
                }
              }
            } else if (
              grant.kind === 'audio' &&
              PLAYABLE_AUDIO_TYPES.has(grant.mimeType) &&
              grant.tooLarge !== true &&
              size <= AUDIO_PREVIEW_LIMIT
            ) {
              const loaded = await this.loadPreviewBytes(
                projectPath,
                rawPath,
                AUDIO_PREVIEW_LIMIT,
                grantRef,
                sessionId,
              )
              if (loaded.kind === 'bytes') {
                preview = buildAudioPreview(grant.mimeType, loaded.bytes)
              }
            } else if (grant.kind === 'video') {
              try {
                const probed = await this.loadPreviewHeadTail(
                  projectPath,
                  rawPath,
                  VIDEO_PROBE_CHUNK_BYTES,
                  grantRef,
                  sessionId,
                )
                if (probed.kind === 'chunks') {
                  preview = inspectVideoMetadata(
                    grant.mimeType,
                    size,
                    probed.head,
                    probed.tail,
                    grantDims,
                  )
                }
              } catch {
                preview = inspectVideoMetadata(
                  grant.mimeType,
                  size,
                  Buffer.alloc(0),
                  Buffer.alloc(0),
                  grantDims,
                )
              }
            } else if (
              grant.kind === 'document' &&
              grant.mimeType === 'application/pdf' &&
              grant.tooLarge !== true &&
              size <= PDF_PREVIEW_LIMIT
            ) {
              const loaded = await this.loadPreviewBytes(
                projectPath,
                rawPath,
                PDF_PREVIEW_LIMIT,
                grantRef,
                sessionId,
              )
              if (loaded.kind === 'bytes') {
                preview = await extractPdfPreview(loaded.bytes)
              }
            } else if (
              grant.kind === 'document' &&
              (grant.mimeType === DOCX_TYPE ||
                grant.mimeType === XLSX_TYPE ||
                grant.mimeType === PPTX_TYPE) &&
              grant.tooLarge !== true &&
              size <= OFFICE_PREVIEW_LIMIT
            ) {
              const loaded = await this.loadPreviewBytes(
                projectPath,
                rawPath,
                OFFICE_PREVIEW_LIMIT,
                grantRef,
                sessionId,
              )
              if (loaded.kind === 'bytes') {
                preview = await extractOfficePreview(grant.mimeType, loaded.bytes)
              }
            }
          }
          return {
            status: 'granted' as const,
            grant: {
              kind: grant.kind,
              mimeType: grant.mimeType,
              size,
              ...grantDims,
              tooLarge: Boolean(grant.tooLarge),
            },
            ...(preview !== null ? { preview } : {}),
          }
        }
        case 'attachmentRead': {
          fields(body, 'id')
          return await handleAttachmentRead(port, body.id)
        }
        case 'attachmentUpdate': {
          optionalFields(body, ['id', 'thumb'], ['scaled'])
          return await handleAttachmentUpdate(port, {
            id: body.id,
            thumb: body.thumb,
            scaled: body.scaled ?? null,
          })
        }
        case 'attachmentHeld': {
          fields(body, 'ids')
          return await handleAttachmentHeld(port, body.ids)
        }
        case 'attachmentMeta': {
          optionalFields(body, ['path'], ['outside', 'root'])
          const outside = body.outside === true
          if (Object.hasOwn(body, 'outside') && typeof body.outside !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          if (outside) {
            if (!safeOutsidePath(body.path)) throw new PreviewError('invalid_path')
            const stat = await port.request('files.statOutside', {
              projectPath,
              path: body.path,
            })
            if (!stat) throw new PreviewError('not_found')
            const normalized = stat.path.replace(/\\/g, '/')
            if (stat.kind === 'file' && sensitiveFile.test(normalized)) {
              throw new PreviewError('operation_restricted')
            }
            let size = 0
            let isDirectory = stat.kind === 'folder'
            if (this.allowLocalFileActions) {
              const valid = validateLocalActionPath(stat.path, platform)
              if (!valid) throw new PreviewError('operation_restricted')
              const info = await lstat(valid)
              if (info.isSymbolicLink()) throw new PreviewError('operation_restricted')
              isDirectory = info.isDirectory()
              size = isDirectory ? 0 : info.size
            }
            const mimeType = isDirectory ? null : guessAttachmentMime(stat.path)
            return {
              path: stat.path,
              absolutePath: this.allowLocalFileActions ? stat.path : null,
              name: nodePath.basename(stat.path),
              size,
              isDirectory,
              mimeType,
              embedMode: attachmentEmbedMode(isDirectory, mimeType, size),
              withinLimit:
                !mimeType || !MODEL_IMAGE_TYPES.includes(mimeType) || size <= ATTACHMENT_BYTES,
              localOpenable: this.allowLocalFileActions,
            }
          }
          const targetRoot = await this.resolveTargetRoot(id, projectPath, body.root)
          const rel = relative(body.path)
          if (sensitiveFile.test(rel)) throw new PreviewError('operation_restricted')
          if (this.allowLocalFileActions) {
            const resolved = await resolveProjectEntry(targetRoot, rel, {
              allowDirectory: true,
              blockSensitive: true,
            })
            const size = resolved.isDirectory ? 0 : resolved.stat.size
            const mimeType = resolved.isDirectory ? null : guessAttachmentMime(rel)
            return {
              path: rel,
              absolutePath: resolved.target,
              name: nodePath.basename(rel),
              size,
              isDirectory: resolved.isDirectory,
              mimeType,
              embedMode: attachmentEmbedMode(resolved.isDirectory, mimeType, size),
              withinLimit:
                !mimeType || !MODEL_IMAGE_TYPES.includes(mimeType) || size <= ATTACHMENT_BYTES,
              localOpenable: true,
            }
          }
          const stat = await port.request('files.stat', { projectPath: targetRoot, path: rel })
          if (!stat) throw new PreviewError('not_found')
          const isDirectory = stat.kind === 'folder'
          const mimeType = isDirectory ? null : guessAttachmentMime(rel)
          return {
            path: rel,
            absolutePath: null,
            name: nodePath.basename(rel),
            size: 0,
            isDirectory,
            mimeType,
            embedMode: isDirectory ? 'link' : 'link',
            withinLimit: true,
            localOpenable: false,
          }
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      if (portErrorCode(error) === 'conflict') throw new PreviewError('conflict')
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'projects.changed') {
      this.pruneViewer()
      return
    }
    if (event.type === 'session.removed' || event.type === 'session.summary') {
      if (event.type === 'session.removed') {
        this.clearViewerForSession(event.sessionId)
      } else if (event.summary.archivedAt != null) {
        this.clearViewerForSession(event.summary.id)
      }
      this.pruneViewer()
      for (const [id, prompt] of [...this.confirmations.entries()]) {
        if (!this.rowMatchesWorkspace(id, prompt.projectPath)) {
          this.confirmations.delete(id)
        }
      }
      for (const watchedPath of [...this.watches.keys()]) {
        this.pruneWatchers(watchedPath)
      }
      return
    }
    if (event.type !== 'files.changed') return
    // A path can name a different entry by the time the prompt is accepted.
    for (const [id, prompt] of this.confirmations) {
      if (prompt.projectPath === event.projectPath) this.confirmations.delete(id)
    }
    const watchers = this.pruneWatchers(event.projectPath)
    if (!watchers) return
    const owners = this.watchOwners.get(event.projectPath)
    let targetId: number | undefined
    for (const rowId of watchers) targetId = rowId
    if (targetId !== undefined) {
      const primary = owners?.get(targetId) ?? event.projectPath
      this.ctx.emit(targetId, {
        event: 'changed',
        project: primary,
        ...(primary !== event.projectPath ? { root: event.projectPath } : {}),
      })
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.clearViewer()
    this.confirmations.clear()
    const active = [...this.watches.keys()]
    this.watches.clear()
    this.watchOwners.clear()
    this.allowedRoots.clear()
    if (this.unwatching.size > 0) {
      await Promise.allSettled([...this.unwatching.values()])
    }
    const projects = [...new Set([...active, ...this.pendingUnwatch])]
    this.pendingUnwatch.clear()
    if (projects.length === 0) return
    const results = await Promise.allSettled(
      projects.map((projectPath) => this.ctx.port.request('files.unwatch', { projectPath })),
    )
    let failed = false
    for (let i = 0; i < results.length; i += 1) {
      if (results[i]?.status === 'rejected') {
        failed = true
        this.pendingUnwatch.add(projects[i]!)
      }
    }
    if (failed) {
      throw new PreviewError('cleanup_failed')
    }
  }
}
