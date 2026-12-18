// Live artifacts service for GPUI --live mode. Reads and manages real host artifacts
// with strict parameter validation, ownership checks, bounded payloads and no untrusted HTML execution.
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
  type CommentThread,
} from '@shared/artifact-comments'
import { isImagePath } from '@shared/artifact-document'
import { CONTENT_ENTRIES, isArtifactTypeName } from '@shared/artifact-types'
import { CANVAS_FILE, type CanvasDoc } from '@shared/canvas-doc'
import type { Deck, Slide } from '@shared/artifact-slides'
import type { Cell, CellInput, Workbook, WorkbookSheet } from '@shared/artifact-sheet'
import { PortRequestError } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_ARTIFACTS = 1_000
const MAX_VERSIONS = 200
const MAX_FILES = 64
const MAX_THREADS = 200
const MAX_COMMENTS_PER_THREAD = 50
const MAX_DOCUMENT_BYTES = 256 * 1024
const MAX_STRUCTURED_BYTES = 512 * 1024
const MAX_PREVIEW_CHARS = 64_000
const MAX_SLIDES = 100
const MAX_SLIDE_BULLETS = 20
const MAX_SLIDE_STATS = 8
const MAX_SLIDE_TABLE_ROWS = 20
const MAX_SLIDE_TABLE_COLS = 8
const MAX_SHEETS = 16
const MAX_SHEET_ROWS = 60
const MAX_SHEET_COLS = 16
const MAX_CELL_CHARS = 200
const MAX_CANVAS_PAGES = 64
const MAX_PROJECT_CHARS = 32_768
const MAX_VERSION = 1_000_000

const LIST_KEYS = new Set(['action'])
const READ_KEYS = new Set(['action', 'id', 'version', 'markSeen'])
const RENAME_KEYS = new Set(['action', 'id', 'title'])
const TRASH_KEYS = new Set(['action', 'id', 'confirm'])
const RESTORE_KEYS = new Set(['action', 'id'])
const COMMENTS_KEYS = new Set(['action', 'id'])
const REPLY_KEYS = new Set(['action', 'id', 'threadId', 'body'])
const RESOLVE_KEYS = new Set(['action', 'id', 'threadId', 'resolved'])

export type WireArtifactKind = 'document' | 'slides' | 'sheet' | 'canvas' | 'web'

export interface WireArtifactSummary {
  id: string
  title: string
  kind: WireArtifactKind
  project: string | null
  projectName: string | null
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

export interface WireSlideStat {
  value: string
  label: string | null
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
  notes: string | null
}

export interface WireSheet {
  name: string
  headers: string[]
  rows: string[][]
  totalRows: number
  totalCols: number
  truncated: boolean
}

export interface WireCanvasPageSummary {
  name: string
  canvas: string
  width: number
  height: number
}

export type WireArtifactContent =
  | {
      kind: 'document'
      markdown: string
      truncated: boolean
      imageCount: number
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
      artifactKind: 'web' | 'canvas' | 'unknown'
      reason: 'webview_required' | 'unsupported_type'
      pages: WireCanvasPageSummary[]
      noteCount: number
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
  anchorText: string
  anchorPath: string
  anchorVersion: number
  anchorPage: string | null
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
  comments: WireCommentThread[] | null
  commentsTruncated: boolean
  commentsError: SafeErrorCode | null
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'read'; id: string; version?: number; markSeen: boolean }
  | { action: 'rename'; id: string; title: string }
  | { action: 'trash'; id: string; confirm: true }
  | { action: 'restore'; id: string }
  | { action: 'comments'; id: string }
  | { action: 'reply'; id: string; threadId: string; body: string }
  | { action: 'resolve'; id: string; threadId: string; resolved: boolean }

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
  return kind === 'document' || kind === 'slides' || kind === 'sheet'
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

function classifyHostError(
  error: unknown,
  fallback: SafeErrorCode = 'request_failed',
): PreviewError {
  if (error instanceof PreviewError) return error
  if (error instanceof PortRequestError && error.code === 'conflict') {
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
  const anchorPage =
    page && typeof page.number === 'number' && Number.isSafeInteger(page.number)
      ? page.name
        ? `${page.number}. ${sanitizeLine(page.name, 80)}`
        : `#${page.number}`
      : null
  const comments = (Array.isArray(thread.comments) ? thread.comments : [])
    .slice(0, MAX_COMMENTS_PER_THREAD)
    .map(sanitizeComment)
  return {
    id: thread.id,
    resolved: thread.resolvedAt !== null && thread.resolvedAt !== undefined,
    resolvedAt: optTimestamp(thread.resolvedAt),
    anchorText: sanitizeLine(thread.anchor?.text, 240),
    anchorPath: sanitizeLine(thread.anchor?.path, 200),
    anchorVersion: posInt(thread.anchor?.version),
    anchorPage,
    anchorMissing: thread.anchor?.missing === true,
    comments,
  }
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

function extractSlidesContent(text: string): WireArtifactContent {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  if (!isRecord(parsed) || !Array.isArray(parsed.slides)) {
    return { kind: 'empty', reason: 'invalid_content' }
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

    if ('title' in s && typeof s.title === 'string') {
      title = sanitizeLine(s.title, 200) || null
    }
    if ('subtitle' in s && typeof s.subtitle === 'string') {
      subtitle = sanitizeLine(s.subtitle, 300) || null
    }
    if (s.layout === 'bullets') {
      flattenBullets(s.bullets, bullets)
    } else if (s.layout === 'two-column') {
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

function extractCanvasOutline(text: string): {
  pages: WireCanvasPageSummary[]
  noteCount: number
} {
  try {
    const parsed = JSON.parse(text) as Partial<CanvasDoc>
    if (!isRecord(parsed)) return { pages: [], noteCount: 0 }
    const canvasNames = new Map<string, string>()
    if (Array.isArray(parsed.canvases)) {
      for (const c of parsed.canvases) {
        if (isRecord(c) && typeof c.id === 'string') {
          canvasNames.set(c.id, sanitizeLine(c.name, 80) || 'Canvas')
        }
      }
    }
    const pages: WireCanvasPageSummary[] = []
    if (Array.isArray(parsed.pages)) {
      for (const p of parsed.pages.slice(0, MAX_CANVAS_PAGES)) {
        if (!isRecord(p)) continue
        pages.push({
          name: sanitizeLine(p.name, 120) || 'Page',
          canvas:
            typeof p.canvas === 'string'
              ? (canvasNames.get(p.canvas) ?? sanitizeLine(p.canvas, 64))
              : 'Canvas',
          width: nonNegInt(p.width),
          height: nonNegInt(p.height),
        })
      }
    }
    const noteCount = Array.isArray(parsed.notes) ? parsed.notes.length : 0
    return { pages, noteCount }
  } catch {
    return { pages: [], noteCount: 0 }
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
      case 'comments': {
        checkAllowedKeys(data, COMMENTS_KEYS)
        return { action: 'comments', id: parseArtifactId(ownField(data, 'id')) }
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

  private async readSafeContent(
    id: string,
    read: ArtifactContent,
    summary: WireArtifactSummary,
  ): Promise<WireArtifactContent> {
    const files = Array.isArray(read.files) ? read.files : []
    const typeName = read.type?.name
    if (typeName !== undefined && !isArtifactTypeName(typeName)) {
      return {
        kind: 'unsupported',
        artifactKind: 'unknown',
        reason: 'unsupported_type',
        pages: [],
        noteCount: 0,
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
      return { kind: 'document', markdown: text, truncated, imageCount }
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
      return extractSlidesContent(decodeUtf8(file.bytes))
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
      let pages: WireCanvasPageSummary[] = []
      let noteCount = 0
      if (canvasFile && nonNegInt(canvasFile.size) <= MAX_STRUCTURED_BYTES) {
        try {
          const file = await this.ctx.port.request('artifacts.file', {
            id,
            version: read.version,
            path: CANVAS_FILE,
          })
          if (file.bytes.byteLength <= MAX_STRUCTURED_BYTES) {
            const outline = extractCanvasOutline(decodeUtf8(file.bytes))
            pages = outline.pages
            noteCount = outline.noteCount
          }
        } catch {
          // Keep unsupported metadata card even if canvas.json outline could not be read.
        }
      }
      return {
        kind: 'unsupported',
        artifactKind: 'canvas',
        reason: 'webview_required',
        pages,
        noteCount,
      }
    }

    return {
      kind: 'unsupported',
      artifactKind: 'web',
      reason: 'webview_required',
      pages: [],
      noteCount: 0,
    }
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

    let content: WireArtifactContent
    try {
      content = await this.readSafeContent(id, read, summary)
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

    const shownVersion = posInt(read.version)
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
      updatedSummary.version,
      shownVersion,
      versions[0]?.version ?? shownVersion,
    )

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
        comments,
        commentsTruncated,
        commentsError,
      },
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
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.knownActive.clear()
    this.knownDeleted.clear()
  }
}
