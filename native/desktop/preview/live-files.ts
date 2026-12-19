import { Buffer } from 'node:buffer'
import { createHash, randomUUID } from 'node:crypto'
import { constants as fsConstants, type Stats } from 'node:fs'
import { lstat, open, realpath } from 'node:fs/promises'
import nodePath from 'node:path'
import { platform, stderr } from 'node:process'
import type { HostEvent } from '@shared/agent-host'
import {
  FILE_MATCH_CHARS,
  FILE_READ_LIMIT,
  FILE_SEARCH_LIMIT,
  type FileContent,
  type FileList,
  type FileSearch,
} from '@shared/files'
import { redactLogText } from '@shared/log/process-log'
import { REDACTED } from '@shared/log/redact'
import { isMediaType, type MediaGrant, type MediaKind } from '@shared/media'
import { portErrorCode } from '@shared/port-rpc'
import { modelImageType } from '../../../src/agent-host/attachments'
import { isInside, samePath } from '../../../src/agent-host/paths'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import { workingPath } from './working'

export const IMAGE_PREVIEW_LIMIT = 4 * 1024 * 1024
export const MAX_IMAGE_DIMENSION = 8_192
export const MAX_IMAGE_PIXELS = 16_777_216
const MEDIA_HEAD_BYTES = 64 * 1024
const SEARCH_QUERY_MAX_CHARS = 256
const SEARCH_QUERY_MAX_BYTES = 512
const SEARCH_RESPONSE_MAX_BYTES = 256 * 1024
const MAX_COPY_PATHS = 50
const MAX_INSPECT_CHUNKS = 128
const INLINE_IMAGE_TYPES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp'])
const MEDIA_KINDS = new Set<MediaKind>(['image', 'audio', 'video', 'document'])
const GRANT_VERSION_RE = /^(\d+):([^:]+):([^:]+):([a-f0-9]{16})$/

export type PreviewReason = 'too-large' | 'animated' | 'unsupported'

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

// The host enforces the canonical root, including symlink targets. Omit unsafe
// names altogether, since redacting a file name can alias another file.
function listing(list: FileList) {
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
    externalSymlinks: keep(list.externalSymlinks),
    truncated,
  }
}

const sensitiveFile =
  /(?:^|\/)(?:\.env(?:\..*)?|\.npmrc|\.netrc|\.pypirc|\.git-credentials|\.ssh\/.*|\.aws\/credentials|id_(?:rsa|dsa|ecdsa|ed25519)|credentials\.json|[^/]+\.(?:pem|key|p12|pfx))$/i

function checkedText(value: unknown): string {
  if (typeof value !== 'string' || /[\0\p{Cs}]/u.test(value))
    throw new PreviewError('invalid_request')
  if (Buffer.byteLength(value) > FILE_READ_LIMIT) throw new PreviewError('text_too_long')
  if (value.includes(REDACTED) || redactLogText(value) !== value)
    throw new PreviewError('operation_restricted')
  return value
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

function matchesGrantFingerprint(
  bytes: Buffer,
  grant: Pick<MediaGrant, 'size' | 'mtimeMs' | 'version'>,
  mtimeMs?: number,
): boolean {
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
  grant: Pick<MediaGrant, 'size' | 'mtimeMs' | 'version'>,
) => Promise<PreviewBytesResult>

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
  grant: Pick<MediaGrant, 'size' | 'mtimeMs' | 'version'>,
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

interface Confirmation {
  projectPath: string
  path: string
  permanently: boolean
  nonce: string
  expires: number
}

export interface FilesServiceOptions {
  readBytes?: PreviewBytesReader
  allowLocalFileActions?: boolean
  revealPath?: RevealLocalPath
  onUnwatchError?: (code: SafeErrorCode) => void
}

async function defaultRevealLocalPath(target: string, isDirectory: boolean): Promise<boolean> {
  const { revealLocalPath } = await import('./live-file-actions')
  return revealLocalPath(target, isDirectory)
}

function defaultReportUnwatchError(code: SafeErrorCode): void {
  stderr.write(`Files unwatch failed (${code}).\n`)
}

export class FilesService {
  private readonly confirmations = new Map<number, Confirmation>()
  private readonly watches = new Map<string, Set<number>>()
  private readonly pendingUnwatch = new Set<string>()
  private readonly unwatching = new Map<string, Promise<void>>()
  private readonly readBytes: PreviewBytesReader
  private readonly allowLocalFileActions: boolean
  private readonly revealPath: RevealLocalPath
  private readonly reportUnwatchError: (code: SafeErrorCode) => void
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    options: FilesServiceOptions = {},
  ) {
    this.readBytes = options.readBytes ?? readProjectPreviewBytes
    this.allowLocalFileActions = options.allowLocalFileActions === true
    this.revealPath = options.revealPath ?? defaultRevealLocalPath
    this.reportUnwatchError = options.onUnwatchError ?? defaultReportUnwatchError
  }

  private rowMatchesWorkspace(id: number, projectPath: string): boolean {
    try {
      return this.ctx.workspace(id, projectPath) === projectPath
    } catch {
      return false
    }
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

  private pruneWatchers(projectPath: string): Set<number> | undefined {
    const watchers = this.watches.get(projectPath)
    if (!watchers) return undefined
    for (const rowId of [...watchers]) {
      if (!this.rowMatchesWorkspace(rowId, projectPath)) {
        watchers.delete(rowId)
      }
    }
    if (watchers.size === 0) {
      this.watches.delete(projectPath)
      this.scheduleUnwatch(projectPath)
      return undefined
    }
    return watchers
  }

  private detachRowFromOtherWatches(id: number, keepPath: string | null): void {
    for (const [watchedPath, watchers] of [...this.watches.entries()]) {
      if (watchedPath === keepPath || !watchers.has(id)) continue
      if (keepPath !== null || !this.rowMatchesWorkspace(id, watchedPath)) {
        watchers.delete(id)
        if (watchers.size === 0) {
          this.watches.delete(watchedPath)
          this.scheduleUnwatch(watchedPath)
        }
      }
    }
  }

  private projectNonMedia(file: Exclude<FileContent, { kind: 'media' }>) {
    const size = validSize(file.size)
    if (file.kind === 'binary') return { kind: 'binary' as const, size }
    if (file.kind === 'too-large' || size > FILE_READ_LIMIT) {
      const limit =
        file.kind === 'too-large' &&
        typeof file.limit === 'number' &&
        Number.isSafeInteger(file.limit) &&
        file.limit > 0
          ? file.limit
          : undefined
      return limit !== undefined
        ? { kind: 'too-large' as const, size, limit }
        : { kind: 'too-large' as const, size }
    }
    const text = redactLogText(file.text)
    const redacted = text !== file.text || text.includes(REDACTED)
    const editable = file.editable && !redacted
    return {
      kind: 'text' as const,
      size,
      text,
      redacted,
      version: editable ? file.version : null,
    }
  }

  private async read(projectPath: string, path: string) {
    if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
    const file = await this.ctx.port.request('files.read', { projectPath, path, asText: true })
    if (file.path !== path) throw new PreviewError('invalid_path')
    if (file.kind === 'media') throw new PreviewError('operation_restricted')
    return this.projectNonMedia(file)
  }

  private async probe(projectPath: string, path: string) {
    const current = await this.read(projectPath, path)
    if (current.kind === 'text') {
      return {
        kind: 'text' as const,
        size: current.size,
        version: current.version,
        redacted: current.redacted,
      }
    }
    return current
  }

  private async preview(projectPath: string, path: string) {
    if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
    const file = await this.ctx.port.request('files.read', { projectPath, path, asText: false })
    if (file.path !== path) throw new PreviewError('invalid_path')
    if (file.kind !== 'media') return this.projectNonMedia(file)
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
      const loaded = await this.readBytes(projectPath, path, IMAGE_PREVIEW_LIMIT, {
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
        case 'list': {
          fields(body)
          const inflightUnwatch = this.unwatching.get(projectPath)
          if (inflightUnwatch) {
            await inflightUnwatch
            if (this.closed) throw new PreviewError('session_closed')
            if (!this.rowMatchesWorkspace(id, projectPath)) {
              throw new PreviewError('operation_restricted')
            }
          }
          const startedWatch = !this.watches.has(projectPath)
          if (startedWatch) {
            await port.request('files.watch', { projectPath })
          }
          if (this.closed) {
            if (startedWatch && !this.watches.has(projectPath)) this.scheduleUnwatch(projectPath)
            throw new PreviewError('session_closed')
          }
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            if (startedWatch && !this.watches.has(projectPath)) this.scheduleUnwatch(projectPath)
            throw new PreviewError('operation_restricted')
          }
          this.pendingUnwatch.delete(projectPath)
          let watchers = this.watches.get(projectPath)
          if (!watchers) {
            watchers = new Set()
            this.watches.set(projectPath, watchers)
          }
          watchers.delete(id)
          watchers.add(id)
          this.detachRowFromOtherWatches(id, projectPath)
          const list = await port.request('files.list', { projectPath })
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            this.pruneWatchers(projectPath)
            throw new PreviewError('operation_restricted')
          }
          return listing(list)
        }
        case 'folder': {
          fields(body, 'path')
          const path = relative(body.path)
          const list = await port.request('files.listFolder', { projectPath, path })
          return listing({ ...list, paths: list.files })
        }
        case 'read':
          fields(body, 'path')
          return await this.read(projectPath, relative(body.path))
        case 'probe': {
          fields(body, 'path')
          const result = await this.probe(projectPath, relative(body.path))
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          return result
        }
        case 'preview':
          fields(body, 'path')
          return await this.preview(projectPath, relative(body.path))
        case 'search': {
          fields(body, 'query')
          const query = checkedSearchQuery(body.query)
          return projectSearch(await port.request('files.search', { projectPath, query }))
        }
        case 'write': {
          fields(body, 'path', 'version', 'text')
          const path = relative(body.path)
          const { version } = body
          if (typeof version !== 'string' || !/^[a-f0-9]{64}$/.test(version))
            throw new PreviewError('invalid_request')
          const text = checkedText(body.text)
          // A caller cannot turn a read-only or masked preview into a writable
          // one by guessing its version. The host checks it again under lock.
          const current = await this.read(projectPath, path)
          if (current.kind !== 'text' || !current.version)
            throw new PreviewError('operation_restricted')
          if (current.version !== version) throw new PreviewError('conflict')
          if (this.closed) throw new PreviewError('session_closed')
          if (!this.rowMatchesWorkspace(id, projectPath)) {
            throw new PreviewError('operation_restricted')
          }
          const saved = await port.request('files.write', { projectPath, path, version, text })
          return { size: saved.size, version: saved.version }
        }
        case 'create': {
          fields(body, 'path', 'kind')
          const path = relative(body.path)
          const { kind } = body
          if (kind !== 'file' && kind !== 'folder') throw new PreviewError('invalid_request')
          await port.request('files.create', { projectPath, path, kind })
          return null
        }
        case 'rename': {
          fields(body, 'from', 'to')
          const from = relative(body.from)
          const to = relative(body.to)
          if (from === to || to.startsWith(from + '/')) throw new PreviewError('invalid_path')
          await port.request('files.rename', { projectPath, from, to })
          return null
        }
        case 'copy': {
          fields(body, 'paths', 'folder')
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
          const copies = await port.request('files.copy', { projectPath, paths, folder })
          if (!Array.isArray(copies) || !copies.every((item) => safePath(item))) {
            throw new PreviewError('request_failed')
          }
          return { paths: copies }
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
        case 'reveal': {
          fields(body, 'path')
          const path = relative(body.path)
          if (!this.allowLocalFileActions) {
            throw new PreviewError('operation_restricted')
          }
          const resolved = await resolveProjectEntry(projectPath, path, {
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
    if (event.type === 'session.removed' || event.type === 'session.summary') {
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
    let targetId: number | undefined
    for (const rowId of watchers) targetId = rowId
    if (targetId !== undefined) {
      this.ctx.emit(targetId, { event: 'changed', project: event.projectPath })
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.confirmations.clear()
    const active = [...this.watches.keys()]
    this.watches.clear()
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
