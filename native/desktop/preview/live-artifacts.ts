// Live artifacts service for GPUI --live mode. Reads and manages real host artifacts
// with strict parameter validation, ownership checks, bounded payloads and no untrusted HTML execution.
import { Buffer } from 'node:buffer'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import {
  ARTIFACT_ID,
  ARTIFACT_TITLE_CHARS,
  longer,
  NO_SESSION,
  type ArtifactContent,
  type ArtifactFileInfo,
  type ArtifactSummary,
  type VersionSummary,
} from '@shared/artifacts'
import {
  COMMENT_CHARS,
  OWNER,
  THREAD_ID,
  type ArtifactComment,
  type CommentAnchor,
  type CommentThread,
} from '@shared/artifact-comments'
import { imagePathOf, isImagePath, markdownImages } from '@shared/artifact-document'
import {
  anchorBlocks,
  blockTag,
  blockWords,
  DOCUMENT_ENTRY,
} from '@shared/artifact-document-anchors'
import { ARTIFACT_ENTRY } from '@shared/artifact-files'
import {
  documentFileName,
  normalizeProjectFile,
  projectFileProblem,
} from '@shared/artifact-project-file'
import { snippet, SNIPPET_CHARS } from '@shared/artifact-runtime/page-messages'
import { CONTENT_ENTRIES, isArtifactTypeName } from '@shared/artifact-types'
import { CANVAS_FILE } from '@shared/canvas-doc'
import type { Deck, Slide } from '@shared/artifact-slides'
import type { Cell, CellInput, Workbook, WorkbookSheet } from '@shared/artifact-sheet'
import { PortRequestError } from '@shared/port-rpc'
import {
  extractWebOverview,
  readCanvasOverview,
  readVersionChanges,
  type WireCanvasNote,
  type WireCanvasOverview,
  type WireCanvasPage,
  type WireCanvasSheet,
  type WireChangeTarget,
  type WireVersionChanges,
  type WireWebOverview,
} from './live-artifact-canvas'
import {
  exportSingleArtifact,
  parseExportSheet,
  parseHostExportFormat,
  type HostExportFormat,
  type WireExportResult,
} from './live-artifacts-export'
import { inspectImageBytes } from './live-files'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export type {
  HostExportFormat,
  WireCanvasNote,
  WireCanvasOverview,
  WireCanvasPage,
  WireCanvasSheet,
  WireChangeTarget,
  WireExportResult,
  WireVersionChanges,
  WireWebOverview,
}

const MAX_ARTIFACTS = 1_000
const MAX_VERSIONS = 200
const MAX_FILES = 64
const MAX_THREADS = 200
const MAX_COMMENTS_PER_THREAD = 50
const MAX_DOCUMENT_BYTES = 256 * 1024
const MAX_STRUCTURED_BYTES = 512 * 1024
const MAX_IMAGE_BYTES = 4 * 1024 * 1024
const MAX_PREVIEW_CHARS = 64_000
const MAX_DOC_ANCHORS = 80
const MAX_DOC_IMAGES = 24
const MAX_SLIDES = 100
const MAX_SLIDE_IMAGES = 8
const MAX_SLIDE_BULLETS = 20
const MAX_SLIDE_STATS = 8
const MAX_SLIDE_TABLE_ROWS = 20
const MAX_SLIDE_TABLE_COLS = 8
const MAX_SHEETS = 16
const MAX_SHEET_ROWS = 60
const MAX_SHEET_COLS = 16
const MAX_CELL_CHARS = 200
const MAX_PROJECT_CHARS = 32_768
const MAX_VERSION = 1_000_000
const MAX_OFFSET = 64 * 1024 * 1024
const MAX_PAGE_NAME_CHARS = 200
const ELEMENT_TAG = /^[a-z][a-z0-9-]{0,31}$/

const LIST_KEYS = new Set(['action'])
const READ_KEYS = new Set(['action', 'id', 'version', 'markSeen'])
const RENAME_KEYS = new Set(['action', 'id', 'title'])
const TRASH_KEYS = new Set(['action', 'id', 'confirm'])
const RESTORE_KEYS = new Set(['action', 'id'])
const RESTORE_VERSION_KEYS = new Set(['action', 'id', 'version', 'baseVersion', 'confirm'])
const COMMENTS_KEYS = new Set(['action', 'id'])
const COMMENT_KEYS = new Set(['action', 'id', 'body', 'anchor'])
const ANCHOR_KEYS = new Set(['offset', 'tag', 'text', 'pageNumber', 'pageName', 'pageFile'])
const REPLY_KEYS = new Set(['action', 'id', 'threadId', 'body'])
const RESOLVE_KEYS = new Set(['action', 'id', 'threadId', 'resolved'])
const IMAGE_KEYS = new Set(['action', 'id', 'version', 'path'])
const SAVE_TO_PROJECT_KEYS = new Set([
  'action',
  'id',
  'version',
  'path',
  'replace',
  'confirmReplace',
])
const STOP_SYNC_KEYS = new Set(['action', 'id', 'version', 'projectFile', 'confirm'])
const EXPORT_KEYS = new Set(['action', 'id', 'version', 'format', 'sheet'])

export type WireArtifactKind = 'document' | 'slides' | 'sheet' | 'canvas' | 'web'

export interface WireArtifactSummary {
  id: string
  title: string
  kind: WireArtifactKind
  project: string | null
  projectName: string | null
  projectFile: string | null
  scratch: boolean
  sessionId: string | null
  sessionTitle: string | null
  agentId: string | null
  version: number
  pages: number
  canvas: boolean
  files: number
  size: number
  createdAt: number
  updatedAt: number
  deletedAt: number | null
  unseen: boolean
  seen: number | null
  editing: boolean
  supported: boolean
}

export interface WireArtifactFile {
  path: string
  size: number
  type: string
}

export interface WireVersionSummary {
  version: number
  createdAt: number
  byAgent: boolean
  note: string | null
  size: number
}

export interface WireDocumentAnchor {
  offset: number
  tag: string
  text: string
}

export interface WireSlideStat {
  value: string
  label: string | null
}

export interface WireSlideImage {
  path: string
  alt: string | null
}

export interface WireSlideColumn {
  heading: string | null
  text: string | null
  bullets: string[]
}

export interface WireSlide {
  index: number
  layout: string
  title: string | null
  subtitle: string | null
  bullets: string[]
  quote: string | null
  attribution: string | null
  stats: WireSlideStat[]
  columns: string[]
  rows: string[][]
  image: string | null
  imageAlt: string | null
  images: WireSlideImage[]
  leftColumn: WireSlideColumn | null
  rightColumn: WireSlideColumn | null
  notes: string | null
}

export type WireImageResult =
  | {
      action: 'image'
      status: 'ready'
      id: string
      version: number
      path: string
      mimeType: 'image/png' | 'image/jpeg' | 'image/gif'
      size: number
      width: number
      height: number
      base64: string
    }
  | {
      action: 'image'
      status: 'too_large'
      id: string
      version: number
      path: string
      size: number
      maxBytes: number
      width?: number
      height?: number
    }
  | {
      action: 'image'
      status: 'animated'
      id: string
      version: number
      path: string
      size: number
      width?: number
      height?: number
    }
  | {
      action: 'image'
      status: 'unsupported'
      id: string
      version: number
      path: string
      size: number
    }

export interface WireSheet {
  name: string
  headers: string[]
  rows: string[][]
  totalRows: number
  totalCols: number
  truncated: boolean
}

export type WireArtifactContent =
  | {
      kind: 'document'
      markdown: string
      truncated: boolean
      imageCount: number
      images: string[]
      anchors: WireDocumentAnchor[]
      suggestedSavePath: string | null
    }
  | {
      kind: 'slides'
      deckTitle: string | null
      aspect: string | null
      totalSlides: number
      truncated: boolean
      slides: WireSlide[]
    }
  | {
      kind: 'sheet'
      workbookTitle: string | null
      totalSheets: number
      truncated: boolean
      sheets: WireSheet[]
    }
  | WireCanvasOverview
  | WireWebOverview
  | {
      kind: 'tooLarge'
      size: number
      maxBytes: number
    }
  | {
      kind: 'empty'
      reason: 'missing_entry' | 'invalid_content'
    }
  | {
      kind: 'unsupported'
      artifactKind: 'unknown'
      reason: 'unsupported_type'
    }

export interface WireCommentMessage {
  n: number
  byAgent: boolean
  byOwner: boolean
  createdAt: number
  body: string
}

export interface WireCommentThread {
  id: string
  resolved: boolean
  resolvedAt: number | null
  sentAt: number | null
  sentTo: string | null
  anchorText: string
  anchorPath: string
  anchorVersion: number
  anchorOffset: number | null
  anchorTag: string | null
  anchorPage: string | null
  anchorPageNumber: number | null
  anchorPageName: string | null
  anchorMissing: boolean
  comments: WireCommentMessage[]
}

export interface WireArtifactDetail {
  summary: WireArtifactSummary
  version: number
  latestVersion: number
  title: string
  files: WireArtifactFile[]
  filesTruncated: boolean
  content: WireArtifactContent
  versions: WireVersionSummary[]
  versionsTruncated: boolean
  changes: WireVersionChanges | null
  changesError: SafeErrorCode | null
  comments: WireCommentThread[] | null
  commentsTruncated: boolean
  commentsError: SafeErrorCode | null
}

interface ParsedCommentAnchorInput {
  offset: number | null
  tag: string | null
  text: string
  pageNumber: number | null
  pageName: string | null
  pageFile: string | null
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'read'; id: string; version?: number; markSeen: boolean }
  | { action: 'rename'; id: string; title: string }
  | { action: 'trash'; id: string; confirm: true }
  | { action: 'restore'; id: string }
  | {
      action: 'restoreVersion'
      id: string
      version: number
      baseVersion: number
      confirm: true
    }
  | { action: 'comments'; id: string }
  | { action: 'comment'; id: string; body: string; anchor: ParsedCommentAnchorInput | null }
  | { action: 'reply'; id: string; threadId: string; body: string }
  | { action: 'resolve'; id: string; threadId: string; resolved: boolean }
  | { action: 'saveToProject'; id: string; version: number; path: string; replace: boolean }
  | {
      action: 'stopSync'
      id: string
      version: number
      projectFile: string
      confirm: true
    }
  | {
      action: 'export'
      id: string
      version: number
      format: HostExportFormat
      sheet?: number
    }
  | {
      action: 'image'
      id: string
      version: number
      path: string
    }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function checkAllowedKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function ownField(raw: Record<string, unknown>, key: string): unknown {
  return Object.hasOwn(raw, key) ? raw[key] : undefined
}

function hasControlChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasDisallowedMultilineChars(value: string): boolean {
  // Allow tab, LF, CR in multiline bodies; reject other control chars and lone surrogates.
  return /(?![\t\n\r])\p{Cc}|[\ud800-\udfff]/u.test(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function posInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 1 ? value : 1
}

function optTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function sanitizeLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value.replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ').trim()
  if (cleaned.length <= maxChars) return cleaned
  return cleaned.slice(0, maxChars).trimEnd()
}

function sanitizeMultiline(value: unknown, maxChars: number): { text: string; truncated: boolean } {
  if (typeof value !== 'string') return { text: '', truncated: false }
  const cleaned = value.replace(/\r\n?/g, '\n').replace(/(?![\t\n])\p{Cc}|[\ud800-\udfff]/gu, '')
  if (cleaned.length <= maxChars) return { text: cleaned, truncated: false }
  return { text: cleaned.slice(0, maxChars), truncated: true }
}

function folderBasename(projectPath: string): string {
  const trimmed = projectPath.replace(/[\\/]+$/, '')
  if (!trimmed) return projectPath
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return sep >= 0 ? trimmed.slice(sep + 1) || trimmed : trimmed
}

function classifyKind(
  summary: Pick<ArtifactSummary, 'type' | 'pages' | 'canvas'>,
): WireArtifactKind {
  if (isArtifactTypeName(summary.type)) return summary.type
  return summary.canvas || nonNegInt(summary.pages) >= 2 ? 'canvas' : 'web'
}

function isSupportedKind(kind: WireArtifactKind): boolean {
  return kind === 'document' || kind === 'slides' || kind === 'sheet' || kind === 'canvas'
}

function parseArtifactId(value: unknown): string {
  if (typeof value !== 'string' || !ARTIFACT_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseThreadId(value: unknown): string {
  if (typeof value !== 'string' || !THREAD_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseVersionParam(value: unknown): number {
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value < 1 ||
    value > MAX_VERSION
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseCommentAnchorInput(value: unknown): ParsedCommentAnchorInput | null {
  if (value === undefined || value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, ANCHOR_KEYS)

  let offset: number | null = null
  const rawOffset = ownField(value, 'offset')
  if (rawOffset !== undefined && rawOffset !== null) {
    if (
      typeof rawOffset !== 'number' ||
      !Number.isSafeInteger(rawOffset) ||
      rawOffset < 0 ||
      rawOffset > MAX_OFFSET
    ) {
      throw new PreviewError('invalid_request')
    }
    offset = rawOffset
  }

  let tag: string | null = null
  const rawTag = ownField(value, 'tag')
  if (rawTag !== undefined && rawTag !== null) {
    if (typeof rawTag !== 'string' || !ELEMENT_TAG.test(rawTag)) {
      throw new PreviewError('invalid_request')
    }
    tag = rawTag
  }

  let text = ''
  const rawText = ownField(value, 'text')
  if (rawText !== undefined && rawText !== null) {
    if (typeof rawText !== 'string' || hasControlChars(rawText) || longer(rawText, SNIPPET_CHARS)) {
      throw new PreviewError('invalid_request')
    }
    text = snippet(rawText, SNIPPET_CHARS)
  }

  let pageNumber: number | null = null
  const rawPageNumber = ownField(value, 'pageNumber')
  if (rawPageNumber !== undefined && rawPageNumber !== null) {
    if (
      typeof rawPageNumber !== 'number' ||
      !Number.isSafeInteger(rawPageNumber) ||
      rawPageNumber < 1 ||
      rawPageNumber > 9_999
    ) {
      throw new PreviewError('invalid_request')
    }
    pageNumber = rawPageNumber
  }

  let pageName: string | null = null
  const rawPageName = ownField(value, 'pageName')
  if (rawPageName !== undefined && rawPageName !== null) {
    if (
      typeof rawPageName !== 'string' ||
      hasControlChars(rawPageName) ||
      longer(rawPageName, MAX_PAGE_NAME_CHARS)
    ) {
      throw new PreviewError('invalid_request')
    }
    const trimmed = rawPageName.trim()
    pageName = trimmed.length > 0 ? trimmed : null
  }
  if (pageNumber === null && pageName !== null) {
    throw new PreviewError('invalid_request')
  }

  let pageFile: string | null = null
  const rawPageFile = ownField(value, 'pageFile')
  if (rawPageFile !== undefined && rawPageFile !== null) {
    if (
      typeof rawPageFile !== 'string' ||
      hasControlChars(rawPageFile) ||
      rawPageFile.length === 0 ||
      rawPageFile.length > 200 ||
      rawPageFile.startsWith('/') ||
      rawPageFile.includes('\\') ||
      rawPageFile.split('/').some((seg) => seg === '' || seg === '.' || seg === '..') ||
      !/\.html?$/i.test(rawPageFile)
    ) {
      throw new PreviewError('invalid_path')
    }
    pageFile = rawPageFile
  }

  return { offset, tag, text, pageNumber, pageName, pageFile }
}

function parseSafeImagePath(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > 260 ||
    hasControlChars(value) ||
    value.includes('\\') ||
    value.startsWith('/') ||
    value.split('/').some((seg) => seg === '' || seg === '.' || seg === '..') ||
    !isImagePath(value)
  ) {
    throw new PreviewError('invalid_path')
  }
  return value
}

function toUint8Array(value: unknown): Uint8Array | null {
  if (value instanceof ArrayBuffer) return new Uint8Array(value)
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
  }
  return null
}

function detectSafeImageMime(bytes: Uint8Array): 'image/png' | 'image/jpeg' | 'image/gif' | null {
  if (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x0a &&
    bytes[6] === 0x1a &&
    bytes[7] === 0x0a
  ) {
    return 'image/png'
  }
  if (bytes.byteLength >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return 'image/jpeg'
  }
  if (
    bytes.byteLength >= 6 &&
    bytes[0] === 0x47 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x38 &&
    (bytes[4] === 0x37 || bytes[4] === 0x39) &&
    bytes[5] === 0x61
  ) {
    return 'image/gif'
  }
  return null
}

function classifyHostError(
  error: unknown,
  fallback: SafeErrorCode = 'request_failed',
): PreviewError {
  if (error instanceof PreviewError) return error
  if (
    (error instanceof PortRequestError ||
      (error instanceof Error && error.name === 'PortRequestError')) &&
    (error as { code?: unknown }).code === 'conflict'
  ) {
    return new PreviewError('conflict')
  }
  return new PreviewError(toSafeErrorCode(error, fallback))
}

function safeAgentId(value: unknown): string | null {
  if (typeof value !== 'string' || !isAgentId(value) || harnessOf(value) === 'fake-agent') {
    return null
  }
  return value
}

function sanitizeFileInfo(file: ArtifactFileInfo): WireArtifactFile | null {
  const path = sanitizeLine(file.path, 260)
  if (!path) return null
  return {
    path,
    size: nonNegInt(file.size),
    type: sanitizeLine(file.type, 120) || 'application/octet-stream',
  }
}

function sanitizeVersionSummary(entry: VersionSummary): WireVersionSummary {
  const note = entry.note ? sanitizeLine(entry.note, 300) : null
  return {
    version: posInt(entry.version),
    createdAt: nonNegInt(entry.createdAt),
    byAgent: typeof entry.author === 'string' && entry.author.trim().length > 0,
    note: note && note.length > 0 ? note : null,
    size: nonNegInt(entry.size),
  }
}

function sanitizeComment(comment: ArtifactComment): WireCommentMessage {
  const { text } = sanitizeMultiline(comment.body, COMMENT_CHARS)
  return {
    n: nonNegInt(comment.n),
    byAgent:
      typeof comment.author?.session === 'string' && comment.author.session.trim().length > 0,
    byOwner: comment.author?.person === OWNER && !comment.author?.session,
    createdAt: nonNegInt(comment.createdAt),
    body: text.trim(),
  }
}

function sanitizeThread(thread: CommentThread): WireCommentThread | null {
  if (typeof thread.id !== 'string' || !THREAD_ID.test(thread.id)) return null
  const page = thread.anchor?.page
  const anchorPageNumber =
    page && typeof page.number === 'number' && Number.isSafeInteger(page.number) && page.number >= 1
      ? page.number
      : null
  const anchorPageName =
    anchorPageNumber !== null && typeof page?.name === 'string'
      ? sanitizeLine(page.name, 80) || null
      : null
  const anchorPage =
    anchorPageNumber !== null
      ? anchorPageName
        ? `${anchorPageNumber}. ${anchorPageName}`
        : `#${anchorPageNumber}`
      : null
  const anchorOffset =
    typeof thread.anchor?.offset === 'number' &&
    Number.isSafeInteger(thread.anchor.offset) &&
    thread.anchor.offset >= 0 &&
    thread.anchor.offset <= MAX_OFFSET
      ? thread.anchor.offset
      : null
  const anchorTag =
    typeof thread.anchor?.tag === 'string' && ELEMENT_TAG.test(thread.anchor.tag)
      ? thread.anchor.tag
      : null
  const sentTo =
    typeof thread.sentTo === 'string' &&
    thread.sentTo.length > 0 &&
    thread.sentTo.length <= 256 &&
    !hasControlChars(thread.sentTo)
      ? thread.sentTo
      : null
  const comments = (Array.isArray(thread.comments) ? thread.comments : [])
    .slice(0, MAX_COMMENTS_PER_THREAD)
    .map(sanitizeComment)
  return {
    id: thread.id,
    resolved: thread.resolvedAt !== null && thread.resolvedAt !== undefined,
    resolvedAt: optTimestamp(thread.resolvedAt),
    sentAt: optTimestamp(thread.sentAt),
    sentTo,
    anchorText: sanitizeLine(thread.anchor?.text, 240),
    anchorPath: sanitizeLine(thread.anchor?.path, 200),
    anchorVersion: posInt(thread.anchor?.version),
    anchorOffset,
    anchorTag,
    anchorPage,
    anchorPageNumber,
    anchorPageName,
    anchorMissing: thread.anchor?.missing === true,
    comments,
  }
}

function extractDocumentImages(markdown: string, files: readonly ArtifactFileInfo[]): string[] {
  const available = new Set<string>()
  for (const file of files) {
    if (typeof file?.path === 'string' && isImagePath(file.path)) {
      available.add(file.path)
    }
  }
  if (available.size === 0) return []
  const ordered: string[] = []
  const seen = new Set<string>()
  try {
    for (const ref of markdownImages(markdown)) {
      if (ordered.length >= MAX_DOC_IMAGES) break
      const resolved = imagePathOf(ref.target)
      if (resolved && available.has(resolved) && !seen.has(resolved)) {
        seen.add(resolved)
        ordered.push(resolved)
      }
    }
  } catch {
    // Fall back to file order if markdown image extraction fails.
  }
  for (const path of available) {
    if (ordered.length >= MAX_DOC_IMAGES) break
    if (!seen.has(path)) {
      seen.add(path)
      ordered.push(path)
    }
  }
  return ordered
}

function extractDocumentAnchors(markdown: string): WireDocumentAnchor[] {
  const out: WireDocumentAnchor[] = []
  try {
    for (const block of anchorBlocks(markdown)) {
      if (out.length >= MAX_DOC_ANCHORS) break
      const tag = blockTag(block.kind)
      if (!ELEMENT_TAG.test(tag)) continue
      const words = blockWords(markdown.slice(block.from, block.to))
      const text = sanitizeLine(words, SNIPPET_CHARS)
      if (!text) continue
      out.push({ offset: block.from, tag, text })
    }
  } catch {
    return []
  }
  return out
}

function flattenBullets(raw: unknown, into: string[]): void {
  if (!Array.isArray(raw)) return
  for (const item of raw) {
    if (into.length >= MAX_SLIDE_BULLETS) return
    if (typeof item === 'string') {
      const line = sanitizeLine(item, 400)
      if (line) into.push(line)
    } else if (isRecord(item)) {
      const text = sanitizeLine(item.text, 400)
      if (text) into.push(text)
      if (Array.isArray(item.bullets)) {
        for (const sub of item.bullets) {
          if (into.length >= MAX_SLIDE_BULLETS) return
          const subLine = sanitizeLine(sub, 360)
          if (subLine) into.push(`  • ${subLine}`)
        }
      }
    }
  }
}

function extractSlideColumn(raw: unknown): WireSlideColumn | null {
  if (!isRecord(raw)) return null
  const heading = sanitizeLine(raw.heading, 160) || null
  const text = sanitizeLine(raw.text, 400) || null
  const bullets: string[] = []
  flattenBullets(raw.bullets, bullets)
  if (!heading && !text && bullets.length === 0) return null
  return { heading, text, bullets }
}

function extractSlidesContent(
  text: string,
  files: readonly ArtifactFileInfo[] = [],
): WireArtifactContent {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  if (!isRecord(parsed) || !Array.isArray(parsed.slides)) {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  const availableImages = new Set<string>()
  for (const f of files) {
    if (typeof f?.path === 'string' && isImagePath(f.path)) {
      availableImages.add(f.path)
    }
  }
  const deck = parsed as unknown as Deck
  const rawSlides = deck.slides
  const slides: WireSlide[] = []
  for (let i = 0; i < Math.min(rawSlides.length, MAX_SLIDES); i++) {
    const s = rawSlides[i] as Slide | undefined
    if (!isRecord(s)) continue
    const layout = sanitizeLine(s.layout, 32) || 'blank'
    let title: string | null = null
    let subtitle: string | null = null
    const bullets: string[] = []
    let quote: string | null = null
    let attribution: string | null = null
    const stats: WireSlideStat[] = []
    const columns: string[] = []
    const rows: string[][] = []
    let image: string | null = null
    let imageAlt: string | null = null
    const images: WireSlideImage[] = []
    const seenImages = new Set<string>()
    let leftColumn: WireSlideColumn | null = null
    let rightColumn: WireSlideColumn | null = null

    const pushImage = (rawPath: unknown, rawAlt: unknown): void => {
      if (typeof rawPath !== 'string' || !isImagePath(rawPath) || !availableImages.has(rawPath)) {
        return
      }
      const alt = sanitizeLine(rawAlt, 240) || null
      if (image === null) {
        image = rawPath
        imageAlt = alt
      }
      if (!seenImages.has(rawPath) && images.length < MAX_SLIDE_IMAGES) {
        seenImages.add(rawPath)
        images.push({ path: rawPath, alt })
      }
    }

    if ('title' in s && typeof s.title === 'string') {
      title = sanitizeLine(s.title, 200) || null
    }
    if ('subtitle' in s && typeof s.subtitle === 'string') {
      subtitle = sanitizeLine(s.subtitle, 300) || null
    }
    if (s.layout === 'bullets') {
      flattenBullets(s.bullets, bullets)
      pushImage(s.image, s.alt)
    } else if (s.layout === 'two-column') {
      leftColumn = extractSlideColumn(s.left)
      rightColumn = extractSlideColumn(s.right)
      for (const col of [s.left, s.right]) {
        if (!isRecord(col)) continue
        const heading = sanitizeLine(col.heading, 160)
        if (heading && bullets.length < MAX_SLIDE_BULLETS) bullets.push(`[${heading}]`)
        const body = sanitizeLine(col.text, 400)
        if (body && bullets.length < MAX_SLIDE_BULLETS) bullets.push(body)
        flattenBullets(col.bullets, bullets)
      }
    } else if (s.layout === 'image') {
      const cap = sanitizeLine(s.caption ?? s.alt, 300)
      if (cap) subtitle = cap
      pushImage(s.image, s.alt ?? s.caption)
    } else if (s.layout === 'quote') {
      quote = sanitizeLine(s.quote, 800) || null
      attribution = sanitizeLine(s.attribution, 200) || null
    } else if (s.layout === 'stats' && Array.isArray(s.stats)) {
      for (const st of s.stats.slice(0, MAX_SLIDE_STATS)) {
        if (!isRecord(st)) continue
        const val = sanitizeLine(st.value, 80)
        if (!val) continue
        stats.push({ value: val, label: sanitizeLine(st.label, 120) || null })
      }
    } else if (s.layout === 'table') {
      if (Array.isArray(s.columns)) {
        for (const c of s.columns.slice(0, MAX_SLIDE_TABLE_COLS)) {
          columns.push(sanitizeLine(c, 120))
        }
      }
      if (Array.isArray(s.rows)) {
        for (const r of s.rows.slice(0, MAX_SLIDE_TABLE_ROWS)) {
          if (!Array.isArray(r)) continue
          rows.push(r.slice(0, MAX_SLIDE_TABLE_COLS).map((cell) => sanitizeLine(cell, 160)))
        }
      }
    }

    if (Array.isArray(s.elements)) {
      for (const el of s.elements.slice(0, 20)) {
        if (!isRecord(el)) continue
        if ((el.type === 'text' || el.type === 'shape') && typeof el.text === 'string') {
          const line = sanitizeLine(el.text, 400)
          if (!line) continue
          if (el.type === 'text' && el.role === 'title' && !title) {
            title = line
          } else if (bullets.length < MAX_SLIDE_BULLETS) {
            bullets.push(line)
          }
        } else if (el.type === 'image') {
          pushImage(el.image, el.alt)
        }
      }
    }

    const notes = typeof s.notes === 'string' ? sanitizeMultiline(s.notes, 1500).text.trim() : ''
    slides.push({
      index: i + 1,
      layout,
      title,
      subtitle,
      bullets,
      quote,
      attribution,
      stats,
      columns,
      rows,
      image,
      imageAlt,
      images,
      leftColumn,
      rightColumn,
      notes: notes || null,
    })
  }
  return {
    kind: 'slides',
    deckTitle: sanitizeLine(deck.title, 200) || null,
    aspect: deck.aspect === '16:9' || deck.aspect === '4:3' ? deck.aspect : null,
    totalSlides: rawSlides.length,
    truncated: rawSlides.length > MAX_SLIDES,
    slides,
  }
}

function parseCellRef(address: string): { col: number; row: number } | null {
  const match = /^([A-Z]{1,3})([1-9]\d{0,4})$/.exec(address)
  if (!match) return null
  const letters = match[1]!
  let col = 0
  for (let i = 0; i < letters.length; i++) {
    col = col * 26 + (letters.charCodeAt(i) - 64)
  }
  const row = Number(match[2]!)
  if (!Number.isSafeInteger(row) || col < 1 || col > 256 || row > 10_000) return null
  return { col: col - 1, row: row - 1 }
}

function colIndexToLetters(index: number): string {
  let n = index + 1
  let out = ''
  while (n > 0) {
    const rem = (n - 1) % 26
    out = String.fromCharCode(65 + rem) + out
    n = Math.floor((n - 1) / 26)
  }
  return out
}

function formatCellInput(input: CellInput): string {
  if (input === null || input === undefined) return ''
  if (typeof input === 'string') return sanitizeLine(input, MAX_CELL_CHARS)
  if (typeof input === 'number') return Number.isFinite(input) ? String(input) : ''
  if (typeof input === 'boolean') return input ? 'TRUE' : 'FALSE'
  if (isRecord(input)) {
    const cell = input as Cell
    if (cell.v !== undefined && cell.v !== null) {
      return formatCellInput(cell.v)
    }
    if (typeof cell.f === 'string' && cell.f.trim()) {
      return sanitizeLine(cell.f, MAX_CELL_CHARS)
    }
  }
  return ''
}

function extractSheetContent(text: string): WireArtifactContent {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  if (!isRecord(parsed) || !Array.isArray(parsed.sheets)) {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  const workbook = parsed as unknown as Workbook
  const rawSheets = workbook.sheets
  const sheets: WireSheet[] = []

  for (const sheet of rawSheets.slice(0, MAX_SHEETS) as WorkbookSheet[]) {
    if (!isRecord(sheet)) continue
    const name = sanitizeLine(sheet.name, 64) || 'Sheet'
    const cells = isRecord(sheet.cells) ? sheet.cells : {}
    let maxRow = -1
    let maxCol = -1
    const grid = new Map<string, string>()

    for (const [address, rawVal] of Object.entries(cells)) {
      const ref = parseCellRef(address)
      if (!ref) continue
      if (ref.row > maxRow) maxRow = ref.row
      if (ref.col > maxCol) maxCol = ref.col
      if (ref.row < MAX_SHEET_ROWS && ref.col < MAX_SHEET_COLS) {
        const formatted = formatCellInput(rawVal as CellInput)
        if (formatted) grid.set(`${ref.row}:${ref.col}`, formatted)
      }
    }

    const totalRows = maxRow + 1
    const totalCols = maxCol + 1
    const shownRows = Math.min(totalRows, MAX_SHEET_ROWS)
    const shownCols = Math.min(totalCols, MAX_SHEET_COLS)
    const headers: string[] = []
    for (let c = 0; c < shownCols; c++) headers.push(colIndexToLetters(c))
    const rows: string[][] = []
    for (let r = 0; r < shownRows; r++) {
      const rowCells: string[] = []
      for (let c = 0; c < shownCols; c++) {
        rowCells.push(grid.get(`${r}:${c}`) ?? '')
      }
      rows.push(rowCells)
    }
    sheets.push({
      name,
      headers,
      rows,
      totalRows,
      totalCols,
      truncated: totalRows > MAX_SHEET_ROWS || totalCols > MAX_SHEET_COLS,
    })
  }

  return {
    kind: 'sheet',
    workbookTitle: sanitizeLine(workbook.title, 200) || null,
    totalSheets: rawSheets.length,
    truncated: rawSheets.length > MAX_SHEETS,
    sheets,
  }
}

function decodeUtf8(bytes: ArrayBuffer): string {
  return new TextDecoder('utf-8', { fatal: false }).decode(new Uint8Array(bytes))
}

export class ArtifactsService {
  private readonly knownActive = new Map<string, WireArtifactSummary>()
  private readonly knownDeleted = new Map<string, WireArtifactSummary>()
  private listed = false
  private closing = false

  constructor(private readonly ctx: ServiceContext) {}

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const action = ownField(data, 'action')
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    switch (action) {
      case 'list':
        checkAllowedKeys(data, LIST_KEYS)
        return { action: 'list' }
      case 'read': {
        checkAllowedKeys(data, READ_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawVersion = ownField(data, 'version')
        const version = rawVersion === undefined ? undefined : parseVersionParam(rawVersion)
        const rawMarkSeen = ownField(data, 'markSeen')
        if (rawMarkSeen !== undefined && typeof rawMarkSeen !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action: 'read', id, version, markSeen: rawMarkSeen === true }
      }
      case 'rename': {
        checkAllowedKeys(data, RENAME_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawTitle = ownField(data, 'title')
        if (typeof rawTitle !== 'string' || hasControlChars(rawTitle)) {
          throw new PreviewError('invalid_request')
        }
        const title = rawTitle.trim()
        if (title.length === 0 || longer(title, ARTIFACT_TITLE_CHARS)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'rename', id, title }
      }
      case 'trash': {
        checkAllowedKeys(data, TRASH_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        if (ownField(data, 'confirm') !== true) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'trash', id, confirm: true }
      }
      case 'restore': {
        checkAllowedKeys(data, RESTORE_KEYS)
        return { action: 'restore', id: parseArtifactId(ownField(data, 'id')) }
      }
      case 'restoreVersion': {
        checkAllowedKeys(data, RESTORE_VERSION_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const baseVersion = parseVersionParam(ownField(data, 'baseVersion'))
        if (ownField(data, 'confirm') !== true || version >= baseVersion) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'restoreVersion', id, version, baseVersion, confirm: true }
      }
      case 'comments': {
        checkAllowedKeys(data, COMMENTS_KEYS)
        return { action: 'comments', id: parseArtifactId(ownField(data, 'id')) }
      }
      case 'comment': {
        checkAllowedKeys(data, COMMENT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawBody = ownField(data, 'body')
        if (typeof rawBody !== 'string' || hasDisallowedMultilineChars(rawBody)) {
          throw new PreviewError('invalid_request')
        }
        const body = rawBody.trim()
        if (body.length === 0 || longer(body, COMMENT_CHARS)) {
          throw new PreviewError('invalid_request')
        }
        const anchor = parseCommentAnchorInput(ownField(data, 'anchor'))
        return { action: 'comment', id, body, anchor }
      }
      case 'reply': {
        checkAllowedKeys(data, REPLY_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        const rawBody = ownField(data, 'body')
        if (typeof rawBody !== 'string' || hasDisallowedMultilineChars(rawBody)) {
          throw new PreviewError('invalid_request')
        }
        const body = rawBody.trim()
        if (body.length === 0 || longer(body, COMMENT_CHARS)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'reply', id, threadId, body }
      }
      case 'resolve': {
        checkAllowedKeys(data, RESOLVE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        const resolved = ownField(data, 'resolved')
        if (typeof resolved !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'resolve', id, threadId, resolved }
      }
      case 'saveToProject': {
        checkAllowedKeys(data, SAVE_TO_PROJECT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const rawPath = ownField(data, 'path')
        if (typeof rawPath !== 'string' || hasControlChars(rawPath)) {
          throw new PreviewError('invalid_path')
        }
        const trimmedPath = rawPath.trim()
        if (projectFileProblem(trimmedPath) !== null) {
          throw new PreviewError('invalid_path')
        }
        const rawReplace = ownField(data, 'replace')
        const rawConfirmReplace = ownField(data, 'confirmReplace')
        if (rawReplace !== undefined && typeof rawReplace !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawConfirmReplace !== undefined && typeof rawConfirmReplace !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawReplace === true && rawConfirmReplace !== true) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'saveToProject',
          id,
          version,
          path: normalizeProjectFile(trimmedPath),
          replace: rawReplace === true && rawConfirmReplace === true,
        }
      }
      case 'stopSync': {
        checkAllowedKeys(data, STOP_SYNC_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const rawProjectFile = ownField(data, 'projectFile')
        if (typeof rawProjectFile !== 'string' || hasControlChars(rawProjectFile)) {
          throw new PreviewError('invalid_path')
        }
        const trimmed = rawProjectFile.trim()
        if (projectFileProblem(trimmed) !== null) {
          throw new PreviewError('invalid_path')
        }
        if (ownField(data, 'confirm') !== true) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'stopSync',
          id,
          version,
          projectFile: normalizeProjectFile(trimmed),
          confirm: true,
        }
      }
      case 'export': {
        checkAllowedKeys(data, EXPORT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const format = parseHostExportFormat(ownField(data, 'format'))
        const sheet = parseExportSheet(ownField(data, 'sheet'), format)
        return { action: 'export', id, version, format, sheet }
      }
      case 'image': {
        checkAllowedKeys(data, IMAGE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const path = parseSafeImagePath(ownField(data, 'path'))
        return { action: 'image', id, version, path }
      }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private projectSummary(raw: ArtifactSummary): WireArtifactSummary | null {
    if (!isRecord(raw) || typeof raw.id !== 'string' || !ARTIFACT_ID.test(raw.id)) {
      return null
    }
    const kind = classifyKind(raw)
    const scratch = raw.scratch === true
    let project: string | null = null
    let projectName: string | null = null
    if (
      !scratch &&
      typeof raw.project === 'string' &&
      raw.project.length > 0 &&
      raw.project.length <= MAX_PROJECT_CHARS &&
      !hasControlChars(raw.project)
    ) {
      project = raw.project
      projectName = folderBasename(raw.project)
    }
    const projectFile =
      !scratch &&
      typeof raw.projectFile === 'string' &&
      !hasControlChars(raw.projectFile) &&
      projectFileProblem(raw.projectFile) === null
        ? normalizeProjectFile(raw.projectFile)
        : null
    const rawSessionId =
      typeof raw.sessionId === 'string' &&
      raw.sessionId !== NO_SESSION &&
      raw.sessionId.length <= 256 &&
      !hasControlChars(raw.sessionId)
        ? raw.sessionId
        : null
    const sessionMeta = rawSessionId ? this.ctx.sessionDirectory?.get(rawSessionId) : undefined
    const sessionTitle = sessionMeta?.title ? sanitizeLine(sessionMeta.title, 160) || null : null
    const agentId = sessionMeta ? safeAgentId(sessionMeta.agentId) : null
    const version = posInt(raw.version)
    const deletedAt = optTimestamp(raw.deletedAt)
    const editing = Array.isArray(raw.editing) && raw.editing.length > 0
    const seen = raw.seen === undefined ? undefined : optTimestamp(raw.seen)
    const unseen =
      seen !== undefined && deletedAt === null && !editing && (seen === null || seen < version)

    return {
      id: raw.id,
      title: sanitizeLine(raw.title, ARTIFACT_TITLE_CHARS) || 'Untitled artifact',
      kind,
      project,
      projectName,
      projectFile,
      scratch,
      sessionId: rawSessionId,
      sessionTitle,
      agentId,
      version,
      pages: nonNegInt(raw.pages),
      canvas: raw.canvas === true,
      files: nonNegInt(raw.files),
      size: nonNegInt(raw.size),
      createdAt: nonNegInt(raw.createdAt),
      updatedAt: nonNegInt(raw.updatedAt),
      deletedAt,
      unseen,
      seen: seen ?? null,
      editing,
      supported: isSupportedKind(kind),
    }
  }

  private async fetchLists(): Promise<{
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    let rawActive: unknown
    let rawDeleted: unknown
    try {
      ;[rawActive, rawDeleted] = await Promise.all([
        this.ctx.port.request('artifacts.list', { deleted: false }),
        this.ctx.port.request('artifacts.list', { deleted: true }),
      ])
    } catch (error) {
      throw classifyHostError(error)
    }

    if (!Array.isArray(rawActive) || !Array.isArray(rawDeleted)) {
      throw new PreviewError('request_failed')
    }

    const itemsTruncated = rawActive.length > MAX_ARTIFACTS
    const deletedTruncated = rawDeleted.length > MAX_ARTIFACTS
    const items: WireArtifactSummary[] = []
    const deleted: WireArtifactSummary[] = []
    const nextActive = new Map<string, WireArtifactSummary>()
    const nextDeleted = new Map<string, WireArtifactSummary>()

    for (const raw of rawActive.slice(0, MAX_ARTIFACTS)) {
      const projected = this.projectSummary(raw as ArtifactSummary)
      if (!projected || projected.deletedAt !== null || nextActive.has(projected.id)) continue
      nextActive.set(projected.id, projected)
      items.push(projected)
    }
    for (const raw of rawDeleted.slice(0, MAX_ARTIFACTS)) {
      const projected = this.projectSummary(raw as ArtifactSummary)
      if (!projected || projected.deletedAt === null || nextDeleted.has(projected.id)) continue
      nextDeleted.set(projected.id, projected)
      deleted.push(projected)
    }

    this.knownActive.clear()
    for (const [id, item] of nextActive) this.knownActive.set(id, item)
    this.knownDeleted.clear()
    for (const [id, item] of nextDeleted) this.knownDeleted.set(id, item)
    this.listed = true
    return { items, deleted, itemsTruncated, deletedTruncated }
  }

  private async resolveOwned(
    id: string,
    scope: 'any' | 'active' | 'deleted',
  ): Promise<WireArtifactSummary> {
    if (!this.listed) {
      await this.fetchLists()
    }
    const active = this.knownActive.get(id)
    const deleted = this.knownDeleted.get(id)
    if (scope === 'active') {
      if (active) return active
      if (deleted) throw new PreviewError('conflict')
      throw new PreviewError('not_found')
    }
    if (scope === 'deleted') {
      if (deleted) return deleted
      if (active) throw new PreviewError('conflict')
      throw new PreviewError('not_found')
    }
    const found = active ?? deleted
    if (!found) throw new PreviewError('not_found')
    return found
  }

  private isAuthorizedProject(projectPath: string | null): boolean {
    if (!projectPath) return false
    try {
      return this.ctx.project(projectPath) === projectPath
    } catch {
      return false
    }
  }

  private async readSafeContent(
    id: string,
    read: ArtifactContent,
    summary: WireArtifactSummary,
    isLatest: boolean,
  ): Promise<WireArtifactContent> {
    const files = Array.isArray(read.files) ? read.files : []
    const typeName = read.type?.name
    if (typeName !== undefined && !isArtifactTypeName(typeName)) {
      return {
        kind: 'unsupported',
        artifactKind: 'unknown',
        reason: 'unsupported_type',
      }
    }

    if (typeName === 'document') {
      const entryName = CONTENT_ENTRIES.document
      const entry = files.find((f) => f.path === entryName)
      const imageCount = files.filter((f) => isImagePath(f.path)).length
      if (!entry) return { kind: 'empty', reason: 'missing_entry' }
      if (nonNegInt(entry.size) > MAX_DOCUMENT_BYTES) {
        return { kind: 'tooLarge', size: nonNegInt(entry.size), maxBytes: MAX_DOCUMENT_BYTES }
      }
      const file = await this.ctx.port.request('artifacts.file', {
        id,
        version: read.version,
        path: entryName,
      })
      if (file.bytes.byteLength > MAX_DOCUMENT_BYTES) {
        return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes: MAX_DOCUMENT_BYTES }
      }
      const { text, truncated } = sanitizeMultiline(decodeUtf8(file.bytes), MAX_PREVIEW_CHARS)
      const anchors = extractDocumentAnchors(text)
      const images = extractDocumentImages(text, files)
      const canSave = !summary.scratch && this.isAuthorizedProject(summary.project)
      const suggestedSavePath = canSave
        ? (summary.projectFile ??
          documentFileName(sanitizeLine(read.title, ARTIFACT_TITLE_CHARS) || summary.title))
        : null
      return {
        kind: 'document',
        markdown: text,
        truncated,
        imageCount,
        images,
        anchors,
        suggestedSavePath,
      }
    }

    if (typeName === 'slides') {
      const entryName = CONTENT_ENTRIES.slides
      const entry = files.find((f) => f.path === entryName)
      if (!entry) return { kind: 'empty', reason: 'missing_entry' }
      if (nonNegInt(entry.size) > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: nonNegInt(entry.size), maxBytes: MAX_STRUCTURED_BYTES }
      }
      const file = await this.ctx.port.request('artifacts.file', {
        id,
        version: read.version,
        path: entryName,
      })
      if (file.bytes.byteLength > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes: MAX_STRUCTURED_BYTES }
      }
      return extractSlidesContent(decodeUtf8(file.bytes), files)
    }

    if (typeName === 'sheet') {
      const entryName = CONTENT_ENTRIES.sheet
      const entry = files.find((f) => f.path === entryName)
      if (!entry) return { kind: 'empty', reason: 'missing_entry' }
      if (nonNegInt(entry.size) > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: nonNegInt(entry.size), maxBytes: MAX_STRUCTURED_BYTES }
      }
      const file = await this.ctx.port.request('artifacts.file', {
        id,
        version: read.version,
        path: entryName,
      })
      if (file.bytes.byteLength > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes: MAX_STRUCTURED_BYTES }
      }
      return extractSheetContent(decodeUtf8(file.bytes))
    }

    // Never execute or transfer untrusted HTML/scripts for canvas or web artifacts.
    const canvasFile = files.find((f) => f.path === CANVAS_FILE)
    const isCanvas = summary.kind === 'canvas' || summary.canvas || canvasFile !== undefined
    if (isCanvas) {
      return readCanvasOverview(this.ctx.port, id, read, isLatest, MAX_STRUCTURED_BYTES)
    }

    return extractWebOverview(read)
  }

  private async readArtifact(
    id: string,
    version: number | undefined,
    markSeen: boolean,
  ): Promise<{ action: 'read'; detail: WireArtifactDetail }> {
    const summary = await this.resolveOwned(id, 'any')
    let read: ArtifactContent
    let rawVersions: unknown
    try {
      ;[read, rawVersions] = await Promise.all([
        this.ctx.port.request('artifacts.read', version === undefined ? { id } : { id, version }),
        this.ctx.port.request('artifacts.versions', { id }),
      ])
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!isRecord(read) || !Array.isArray(read.files) || !Array.isArray(rawVersions)) {
      throw new PreviewError('request_failed')
    }

    const shownVersion = posInt(read.version)
    const versionsTruncated = rawVersions.length > MAX_VERSIONS
    const versions = rawVersions
      .slice(0, MAX_VERSIONS)
      .map((entry) => sanitizeVersionSummary(entry as VersionSummary))
    const filesTruncated = read.files.length > MAX_FILES
    const files = read.files
      .slice(0, MAX_FILES)
      .map(sanitizeFileInfo)
      .filter((item): item is WireArtifactFile => item !== null)
    const latestVersion = Math.max(
      summary.version,
      shownVersion,
      versions[0]?.version ?? shownVersion,
    )
    const isLatest = version === undefined || shownVersion >= latestVersion

    const prevVersion = versions.find((v) => v.version < shownVersion)?.version ?? null
    const compareFrom = shownVersion < latestVersion ? shownVersion : prevVersion
    const compareTo = shownVersion < latestVersion ? latestVersion : shownVersion

    const changesPromise =
      compareFrom !== null && compareFrom < compareTo
        ? readVersionChanges(this.ctx.port, id, compareFrom, compareTo)
        : Promise.resolve({ changes: null, error: null })

    let content: WireArtifactContent
    try {
      content = await this.readSafeContent(id, read, summary, isLatest)
    } catch (error) {
      throw classifyHostError(error)
    }

    let comments: WireCommentThread[] | null = null
    let commentsTruncated = false
    let commentsError: SafeErrorCode | null = null
    try {
      const rawThreads: unknown = await this.ctx.port.request('artifacts.comments', { id })
      if (!Array.isArray(rawThreads)) {
        commentsError = 'request_failed'
      } else {
        commentsTruncated = rawThreads.length > MAX_THREADS
        comments = rawThreads
          .slice(0, MAX_THREADS)
          .map((item) => sanitizeThread(item as CommentThread))
          .filter((item): item is WireCommentThread => item !== null)
      }
    } catch (error) {
      commentsError = classifyHostError(error).code
    }

    const changesResult = await changesPromise

    let updatedSummary = summary
    if (markSeen && summary.deletedAt === null && shownVersion >= summary.version) {
      try {
        const res = await this.ctx.port.request('artifacts.seen', { id, version: shownVersion })
        const seen = optTimestamp(res?.seen) ?? shownVersion
        updatedSummary = {
          ...summary,
          seen,
          unseen: seen < summary.version,
        }
        this.knownActive.set(id, updatedSummary)
      } catch {
        // Marking seen is non-fatal for reading.
      }
    }

    return {
      action: 'read',
      detail: {
        summary: { ...updatedSummary, version: latestVersion },
        version: shownVersion,
        latestVersion,
        title: sanitizeLine(read.title, ARTIFACT_TITLE_CHARS) || updatedSummary.title,
        files,
        filesTruncated,
        content,
        versions,
        versionsTruncated,
        changes: changesResult.changes,
        changesError: changesResult.error,
        comments,
        commentsTruncated,
        commentsError,
      },
    }
  }

  private async restoreHistoricalVersion(
    id: string,
    version: number,
    baseVersion: number,
  ): Promise<{
    action: 'restoreVersion'
    id: string
    version: number
    detail: WireArtifactDetail
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    // Always refresh before restoring so version drift or deletion is caught before writing.
    await this.fetchLists()
    const current = this.knownActive.get(id)
    if (!current) {
      throw new PreviewError(this.knownDeleted.has(id) ? 'conflict' : 'not_found')
    }
    if (current.version !== baseVersion || version >= current.version) {
      throw new PreviewError('conflict')
    }

    let rawVersions: unknown
    try {
      rawVersions = await this.ctx.port.request('artifacts.versions', { id })
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!Array.isArray(rawVersions)) {
      throw new PreviewError('request_failed')
    }
    const latestFromHost = rawVersions.reduce<number>(
      (max, entry) => Math.max(max, posInt((entry as VersionSummary)?.version)),
      0,
    )
    if (latestFromHost !== baseVersion) {
      throw new PreviewError('conflict')
    }
    const targetExists = rawVersions.some((entry) => (entry as VersionSummary)?.version === version)
    if (!targetExists) {
      throw new PreviewError('not_found')
    }

    let restored: { version: number }
    try {
      restored = await this.ctx.port.request('artifacts.restoreVersion', {
        id,
        version,
        baseVersion,
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    const nextVersion = posInt(restored?.version)
    const lists = await this.fetchLists()
    const read = await this.readArtifact(id, nextVersion, true)
    return {
      action: 'restoreVersion',
      id,
      version: nextVersion,
      detail: read.detail,
      ...lists,
    }
  }

  private async createCommentThread(
    id: string,
    body: string,
    input: ParsedCommentAnchorInput | null,
  ): Promise<{ action: 'comment'; id: string; thread: WireCommentThread }> {
    const summary = await this.resolveOwned(id, 'active')
    const anchorPath =
      summary.kind === 'document'
        ? DOCUMENT_ENTRY
        : summary.kind === 'canvas' && input?.pageFile
          ? input.pageFile
          : ARTIFACT_ENTRY
    const anchor: CommentAnchor = {
      version: summary.version,
      path: anchorPath,
      page: input?.pageNumber != null ? { number: input.pageNumber, name: input.pageName } : null,
      offset: summary.kind === 'document' ? (input?.offset ?? null) : null,
      tag: summary.kind === 'document' ? (input?.tag ?? null) : null,
      text: input?.text ?? '',
      missing: false,
    }
    try {
      const raw = await this.ctx.port.request('artifacts.comment', { id, anchor, body })
      const thread = sanitizeThread(raw)
      if (!thread) throw new PreviewError('request_failed')
      return { action: 'comment', id, thread }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async readSafeImage(
    id: string,
    version: number,
    filePath: string,
  ): Promise<WireImageResult> {
    await this.resolveOwned(id, 'any')
    let read: unknown
    try {
      read = await this.ctx.port.request('artifacts.read', { id, version })
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!isRecord(read) || read.version !== version || !Array.isArray(read.files)) {
      throw new PreviewError('conflict')
    }
    const entry = read.files.find((f) => isRecord(f) && f.path === filePath) as
      Record<string, unknown> | undefined
    if (!entry) {
      throw new PreviewError('not_found')
    }
    const declaredSize = nonNegInt(entry.size)
    if (declaredSize > MAX_IMAGE_BYTES) {
      return {
        action: 'image',
        status: 'too_large',
        id,
        version,
        path: filePath,
        size: declaredSize,
        maxBytes: MAX_IMAGE_BYTES,
      }
    }
    let rawFile: unknown
    try {
      rawFile = await this.ctx.port.request('artifacts.file', { id, version, path: filePath })
    } catch (error) {
      throw classifyHostError(error)
    }
    const bytes = isRecord(rawFile) ? toUint8Array(rawFile.bytes) : null
    if (!bytes) {
      throw new PreviewError('request_failed')
    }
    if (bytes.byteLength > MAX_IMAGE_BYTES) {
      return {
        action: 'image',
        status: 'too_large',
        id,
        version,
        path: filePath,
        size: bytes.byteLength,
        maxBytes: MAX_IMAGE_BYTES,
      }
    }
    const mimeType = detectSafeImageMime(bytes)
    if (!mimeType) {
      return {
        action: 'image',
        status: 'unsupported',
        id,
        version,
        path: filePath,
        size: bytes.byteLength,
      }
    }
    const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    const inspected = inspectImageBytes(mimeType, buf)
    if (inspected.kind === 'too-large') {
      return {
        action: 'image',
        status: 'too_large',
        id,
        version,
        path: filePath,
        size: buf.length,
        maxBytes: MAX_IMAGE_BYTES,
        width: inspected.width,
        height: inspected.height,
      }
    }
    if (inspected.kind === 'animated') {
      return {
        action: 'image',
        status: 'animated',
        id,
        version,
        path: filePath,
        size: buf.length,
        ...(inspected.width !== undefined && inspected.height !== undefined
          ? { width: inspected.width, height: inspected.height }
          : {}),
      }
    }
    if (inspected.kind !== 'ok') {
      return {
        action: 'image',
        status: 'unsupported',
        id,
        version,
        path: filePath,
        size: buf.length,
      }
    }
    return {
      action: 'image',
      status: 'ready',
      id,
      version,
      path: filePath,
      mimeType,
      size: buf.length,
      width: inspected.width,
      height: inspected.height,
      base64: buf.toString('base64'),
    }
  }

  private async saveDocumentToProject(
    id: string,
    version: number,
    filePath: string,
    replace: boolean,
  ): Promise<{ action: 'saveToProject'; id: string; version: number; path: string }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.kind !== 'document' || summary.scratch || !summary.project) {
      throw new PreviewError('operation_restricted')
    }
    try {
      this.ctx.project(summary.project)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    try {
      const result: unknown = await this.ctx.port.request('artifacts.saveToProject', {
        id,
        version,
        path: filePath,
        sync: false,
        replace,
      })
      if (
        !isRecord(result) ||
        typeof result.path !== 'string' ||
        hasControlChars(result.path) ||
        projectFileProblem(result.path) !== null
      ) {
        throw new PreviewError('request_failed')
      }
      const savedPath = normalizeProjectFile(result.path)
      if (savedPath !== filePath) {
        throw new PreviewError('request_failed')
      }
      return { action: 'saveToProject', id, version, path: savedPath }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async stopArtifactSync(
    id: string,
    version: number,
    projectFile: string,
  ): Promise<{
    action: 'stopSync'
    id: string
    version: number
    stoppedPath: string
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    // Re-read fresh host state before mutating so stale version, editing, or changed binding aborts.
    await this.fetchLists()
    const fresh = await this.resolveOwned(id, 'active')
    if (fresh.kind !== 'document' || fresh.scratch || !fresh.project) {
      throw new PreviewError('operation_restricted')
    }
    try {
      this.ctx.project(fresh.project)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    if (
      fresh.editing ||
      fresh.version !== version ||
      fresh.projectFile === null ||
      fresh.projectFile !== projectFile
    ) {
      throw new PreviewError('conflict')
    }
    try {
      await this.ctx.port.request('artifacts.stopSync', { id })
    } catch (error) {
      throw classifyHostError(error)
    }
    const lists = await this.fetchLists()
    const after = this.knownActive.get(id)
    if (!after || after.projectFile !== null) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'stopSync',
      id,
      version: after.version,
      stoppedPath: projectFile,
      ...lists,
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    switch (event.type) {
      case 'artifacts.changed':
        this.ctx.emit(0, { event: 'changed' })
        break
      case 'artifacts.version':
        if (
          ARTIFACT_ID.test(event.id) &&
          Number.isSafeInteger(event.version) &&
          event.version >= 1
        ) {
          this.ctx.emit(0, { event: 'version', id: event.id, version: event.version })
        }
        break
      case 'artifacts.seen':
        if (
          ARTIFACT_ID.test(event.id) &&
          Number.isSafeInteger(event.version) &&
          event.version >= 1
        ) {
          const active = this.knownActive.get(event.id)
          if (active) {
            this.knownActive.set(event.id, {
              ...active,
              seen: event.version,
              unseen: event.version < active.version,
            })
          }
          this.ctx.emit(0, { event: 'seen', id: event.id, version: event.version })
        }
        break
      case 'artifacts.comments':
        if (ARTIFACT_ID.test(event.id)) {
          this.ctx.emit(0, { event: 'comments', id: event.id })
        }
        break
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)

    switch (req.action) {
      case 'list': {
        const lists = await this.fetchLists()
        return { action: 'list', ...lists }
      }
      case 'read':
        return this.readArtifact(req.id, req.version, req.markSeen)
      case 'rename': {
        await this.resolveOwned(req.id, 'active')
        try {
          await this.ctx.port.request('artifacts.rename', { id: req.id, title: req.title })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'rename', id: req.id, title: req.title, ...lists }
      }
      case 'trash': {
        await this.resolveOwned(req.id, 'active')
        try {
          // Reversible delete only; never expose permanently: true here.
          await this.ctx.port.request('artifacts.delete', { id: req.id })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'trash', id: req.id, ...lists }
      }
      case 'restore': {
        await this.resolveOwned(req.id, 'deleted')
        try {
          await this.ctx.port.request('artifacts.undelete', { id: req.id })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'restore', id: req.id, ...lists }
      }
      case 'restoreVersion':
        return this.restoreHistoricalVersion(req.id, req.version, req.baseVersion)
      case 'comments': {
        await this.resolveOwned(req.id, 'any')
        try {
          const raw: unknown = await this.ctx.port.request('artifacts.comments', { id: req.id })
          if (!Array.isArray(raw)) throw new PreviewError('request_failed')
          const threads = raw
            .slice(0, MAX_THREADS)
            .map((item) => sanitizeThread(item as CommentThread))
            .filter((item): item is WireCommentThread => item !== null)
          return {
            action: 'comments',
            id: req.id,
            threads,
            truncated: raw.length > MAX_THREADS,
          }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'comment':
        return this.createCommentThread(req.id, req.body, req.anchor)
      case 'reply': {
        await this.resolveOwned(req.id, 'active')
        try {
          const raw = await this.ctx.port.request('artifacts.reply', {
            id: req.id,
            threadId: req.threadId,
            body: req.body,
          })
          const thread = sanitizeThread(raw)
          if (!thread) throw new PreviewError('request_failed')
          return { action: 'reply', id: req.id, thread }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'resolve': {
        await this.resolveOwned(req.id, 'active')
        try {
          const raw = await this.ctx.port.request('artifacts.resolve', {
            id: req.id,
            threadId: req.threadId,
            resolved: req.resolved,
          })
          const thread = sanitizeThread(raw)
          if (!thread) throw new PreviewError('request_failed')
          return { action: 'resolve', id: req.id, thread }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'saveToProject':
        return this.saveDocumentToProject(req.id, req.version, req.path, req.replace)
      case 'stopSync':
        return this.stopArtifactSync(req.id, req.version, req.projectFile)
      case 'export': {
        const summary = await this.resolveOwned(req.id, 'active')
        try {
          return await exportSingleArtifact(
            this.ctx.port,
            summary,
            req.version,
            req.format,
            req.sheet,
            MAX_STRUCTURED_BYTES,
          )
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'image':
        return this.readSafeImage(req.id, req.version, req.path)
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.knownActive.clear()
    this.knownDeleted.clear()
  }
}
