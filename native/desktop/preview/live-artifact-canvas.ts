// Bounded read-only Canvas overview, static Web summary, and version diff projection
// for live-artifacts.ts. Never executes HTML/scripts or trusts unverified version state.
import type { ArtifactContent } from '@shared/artifacts'
import { CANVAS_FILE, NOTE_COLORS, NOTE_KINDS } from '@shared/canvas-doc'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export const MAX_CANVASES = 20
export const MAX_CANVAS_PAGES = 64
export const MAX_CANVAS_NOTES = 120
export const MAX_WEB_HTML_SCAN_CHARS = 256 * 1024
export const MAX_WEB_HEADINGS = 8
export const MAX_CHANGE_ITEMS = 12
const MAX_COORD = 1_000_000
const MIN_PAGE_DIM = 1
const MAX_PAGE_DIM = 20_000

export interface WireCanvasSheet {
  id: string
  name: string
}

export interface WireCanvasPage {
  id: string
  canvasId: string
  canvasName: string
  name: string
  file: string
  x: number
  y: number
  width: number
  height: number
  locked: boolean
}

export interface WireCanvasNote {
  id: string
  canvasId: string
  kind: string
  color: string
  text: string
  done: boolean
  byAgent: boolean
  x: number
  y: number
  width: number
  height: number
}

export interface WireCanvasOverview {
  kind: 'canvas'
  source: 'live' | 'version'
  legacy: boolean
  canvases: WireCanvasSheet[]
  pages: WireCanvasPage[]
  notes: WireCanvasNote[]
  totalCanvases: number
  totalPages: number
  totalNotes: number
  truncated: boolean
}

export interface WireWebOverview {
  kind: 'web'
  entryPath: string
  pageTitle: string | null
  headings: string[]
  fileCount: number
  totalBytes: number
}

export interface WireChangeTarget {
  label: string
  slideNumber?: number
  frameFile?: string
  frameName?: string
  heading?: string
  sheetName?: string
}

export interface WireVersionChanges {
  from: number
  to: number
  kind: 'frames' | 'files' | 'sections' | 'slides' | 'ranges'
  count: number
  items: string[]
  targets: WireChangeTarget[]
  truncated: boolean
}

export interface VersionChangesResult {
  changes: WireVersionChanges | null
  error: SafeErrorCode | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function sanitizeLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value.replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ').trim()
  if (cleaned.length <= maxChars) return cleaned
  return cleaned.slice(0, maxChars).trimEnd()
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function clampCoord(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return 0
  return Math.round(Math.max(-MAX_COORD, Math.min(MAX_COORD, value)))
}

function clampDim(value: unknown, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.round(Math.max(MIN_PAGE_DIM, Math.min(MAX_PAGE_DIM, value)))
}

function decodeUtf8(bytes: ArrayBuffer): string {
  return new TextDecoder('utf-8', { fatal: false }).decode(new Uint8Array(bytes))
}

function decodeBasicEntities(text: string): string {
  return text
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'")
}

function stripTagsToPlainText(fragment: string, maxChars: number): string {
  const withoutTags = fragment.replace(/<[^>]*>/g, ' ').replace(/[<>]/g, ' ')
  return sanitizeLine(decodeBasicEntities(withoutTags).replace(/\s+/g, ' '), maxChars)
}

function projectCanvasDoc(doc: unknown, source: 'live' | 'version'): WireCanvasOverview | null {
  if (!isRecord(doc)) return null
  if (!Array.isArray(doc.canvases) || !Array.isArray(doc.pages)) return null
  if (doc.notes !== undefined && !Array.isArray(doc.notes)) return null
  const rawCanvases = doc.canvases
  const rawPages = doc.pages
  const rawNotes = doc.notes ?? []

  const canvases: WireCanvasSheet[] = []
  const canvasNames = new Map<string, string>()
  for (const item of rawCanvases.slice(0, MAX_CANVASES)) {
    if (!isRecord(item) || typeof item.id !== 'string') continue
    const id = sanitizeLine(item.id, 64)
    if (!id || canvasNames.has(id)) continue
    const name = sanitizeLine(item.name, 120) || 'Canvas'
    canvasNames.set(id, name)
    canvases.push({ id, name })
  }

  const pages: WireCanvasPage[] = []
  const seenPages = new Set<string>()
  for (const item of rawPages.slice(0, MAX_CANVAS_PAGES)) {
    if (!isRecord(item)) continue
    const id = sanitizeLine(item.id, 64) || `page-${pages.length + 1}`
    if (seenPages.has(id)) continue
    seenPages.add(id)
    const canvasId =
      typeof item.canvas === 'string' && canvasNames.has(item.canvas)
        ? item.canvas
        : (canvases[0]?.id ?? 'default')
    if (!canvasNames.has(canvasId)) {
      canvasNames.set(canvasId, 'Canvas')
      canvases.push({ id: canvasId, name: 'Canvas' })
    }
    pages.push({
      id,
      canvasId,
      canvasName: canvasNames.get(canvasId) ?? 'Canvas',
      name: sanitizeLine(item.name, 120) || `Page ${pages.length + 1}`,
      file: sanitizeLine(item.file, 200),
      x: clampCoord(item.x),
      y: clampCoord(item.y),
      width: clampDim(item.width, 1280),
      height: clampDim(item.height, 800),
      locked: item.locked === true,
    })
  }

  const notes: WireCanvasNote[] = []
  const seenNotes = new Set<string>()
  for (const item of rawNotes.slice(0, MAX_CANVAS_NOTES)) {
    if (!isRecord(item)) continue
    const kind =
      typeof item.kind === 'string' && (NOTE_KINDS as readonly string[]).includes(item.kind)
        ? item.kind
        : 'text'
    const id = sanitizeLine(item.id, 64) || `note-${notes.length + 1}`
    if (seenNotes.has(id)) continue
    seenNotes.add(id)
    const canvasId =
      typeof item.canvas === 'string' && canvasNames.has(item.canvas)
        ? item.canvas
        : (canvases[0]?.id ?? 'default')
    const color =
      typeof item.color === 'string' && (NOTE_COLORS as readonly string[]).includes(item.color)
        ? item.color
        : 'ink'
    let x = clampCoord(item.x)
    let y = clampCoord(item.y)
    let width = clampDim(item.width, 200)
    let height = 80
    let text = ''
    if (kind === 'text' || kind === 'sticky') {
      text = sanitizeLine(item.text, 280)
      height = kind === 'sticky' ? 140 : 48
    } else if (kind === 'rect' || kind === 'ellipse' || kind === 'line' || kind === 'arrow') {
      const x1 = clampCoord(item.x1)
      const y1 = clampCoord(item.y1)
      const x2 = clampCoord(item.x2)
      const y2 = clampCoord(item.y2)
      x = Math.min(x1, x2)
      y = Math.min(y1, y2)
      width = clampDim(Math.abs(x2 - x1), 80)
      height = clampDim(Math.abs(y2 - y1), 60)
    } else if (kind === 'pen' && Array.isArray(item.points) && item.points.length >= 2) {
      x = clampCoord(item.points[0])
      y = clampCoord(item.points[1])
      width = 120
      height = 60
    }
    notes.push({
      id,
      canvasId,
      kind,
      color,
      text,
      done: item.done === true,
      byAgent: typeof item.by === 'string' && item.by.trim().length > 0,
      x,
      y,
      width,
      height,
    })
  }

  return {
    kind: 'canvas',
    source,
    legacy: false,
    canvases,
    pages,
    notes,
    totalCanvases: rawCanvases.length,
    totalPages: rawPages.length,
    totalNotes: rawNotes.length,
    truncated:
      rawCanvases.length > MAX_CANVASES ||
      rawPages.length > MAX_CANVAS_PAGES ||
      rawNotes.length > MAX_CANVAS_NOTES,
  }
}

function hasLegacyCanvasHtml(read: ArtifactContent): boolean {
  if (typeof read.html === 'string' && read.html.trim().length > 0) return true
  const files = Array.isArray(read.files) ? read.files : []
  return files.some((f) => typeof f.path === 'string' && /\.html?$/i.test(f.path))
}

function legacyCanvasOverview(source: 'live' | 'version'): WireCanvasOverview {
  return {
    kind: 'canvas',
    source,
    legacy: true,
    canvases: [],
    pages: [],
    notes: [],
    totalCanvases: 0,
    totalPages: 0,
    totalNotes: 0,
    truncated: false,
  }
}

export async function readCanvasOverview(
  port: HostRequester,
  id: string,
  read: ArtifactContent,
  isLatest: boolean,
  maxBytes: number,
): Promise<WireCanvasOverview | { kind: 'tooLarge'; size: number; maxBytes: number }> {
  // Only query live canvas state when viewing the latest version, and verify version match.
  let liveFailure: SafeErrorCode | null = null
  if (isLatest) {
    try {
      const state: unknown = await port.request('artifacts.canvas', { id })
      if (!isRecord(state) || typeof state.version !== 'number') {
        liveFailure = 'request_failed'
      } else if (typeof read.version === 'number' && state.version === read.version) {
        if (state.doc !== null && state.doc !== undefined) {
          const projected = projectCanvasDoc(state.doc, 'live')
          if (projected) return projected
          liveFailure = 'request_failed'
        } else if (state.doc === null && state.legacy === true) {
          return legacyCanvasOverview('live')
        } else {
          liveFailure = 'request_failed'
        }
      }
    } catch (error) {
      liveFailure = toSafeErrorCode(error, 'request_failed')
    }
  }

  const files = Array.isArray(read.files) ? read.files : []
  const canvasFile = files.find((f) => f.path === CANVAS_FILE)
  if (!canvasFile) {
    if (liveFailure !== null) {
      throw new PreviewError(liveFailure)
    }
    if (hasLegacyCanvasHtml(read)) {
      return legacyCanvasOverview('version')
    }
    throw new PreviewError('request_failed')
  }
  if (nonNegInt(canvasFile.size) > maxBytes) {
    return { kind: 'tooLarge', size: nonNegInt(canvasFile.size), maxBytes }
  }
  const file = await port.request('artifacts.file', {
    id,
    version: read.version,
    path: CANVAS_FILE,
  })
  if (file.bytes.byteLength > maxBytes) {
    return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes }
  }

  let parsed: unknown
  try {
    parsed = JSON.parse(decodeUtf8(file.bytes))
  } catch {
    throw new PreviewError('request_failed')
  }
  const projected = projectCanvasDoc(parsed, 'version')
  if (!projected) {
    throw new PreviewError('request_failed')
  }
  // Only fall back to static version snapshot after a live failure when usable content exists.
  if (
    liveFailure !== null &&
    projected.canvases.length === 0 &&
    projected.pages.length === 0 &&
    projected.notes.length === 0
  ) {
    throw new PreviewError(liveFailure)
  }
  return projected
}

export function extractWebOverview(read: ArtifactContent): WireWebOverview {
  const files = Array.isArray(read.files) ? read.files : []
  let totalBytes = 0
  for (const f of files) totalBytes += nonNegInt(f.size)
  const entryPath =
    sanitizeLine(files.find((f) => f.path === 'index.html')?.path ?? files[0]?.path, 200) ||
    'index.html'

  let pageTitle: string | null = null
  const headings: string[] = []
  if (
    typeof read.html === 'string' &&
    read.html.length > 0 &&
    read.html.length <= MAX_WEB_HTML_SCAN_CHARS
  ) {
    // Strip executable/style/comment blocks completely before extracting plain text.
    const safeHtml = read.html
      .replace(/<!--[\s\S]*?-->/g, ' ')
      .replace(/<(script|style|noscript|template)\b[^>]*>[\s\S]*?<\/\1>/gi, ' ')
    const titleMatch = /<title\b[^>]*>([\s\S]*?)<\/title>/i.exec(safeHtml)
    if (titleMatch?.[1]) {
      const cleaned = stripTagsToPlainText(titleMatch[1], 120)
      if (cleaned) pageTitle = cleaned
    }
    const headingRegex = /<h[1-3]\b[^>]*>([\s\S]*?)<\/h[1-3]>/gi
    let match: RegExpExecArray | null
    while ((match = headingRegex.exec(safeHtml)) !== null && headings.length < MAX_WEB_HEADINGS) {
      const cleaned = stripTagsToPlainText(match[1] ?? '', 120)
      if (cleaned && !headings.includes(cleaned)) headings.push(cleaned)
    }
  }

  return {
    kind: 'web',
    entryPath,
    pageTitle,
    headings,
    fileCount: files.length,
    totalBytes,
  }
}

export async function readVersionChanges(
  port: HostRequester,
  id: string,
  from: number,
  to: number,
): Promise<VersionChangesResult> {
  if (from === to || from < 1 || to < 1) return { changes: null, error: null }
  let res: unknown
  try {
    res = await port.request('artifacts.changes', { id, from, to })
  } catch (error) {
    return { changes: null, error: toSafeErrorCode(error, 'request_failed') }
  }

  if (!isRecord(res) || !Object.prototype.hasOwnProperty.call(res, 'changes')) {
    return { changes: null, error: 'request_failed' }
  }
  const changes = res.changes
  if (changes === null) {
    return { changes: null, error: null }
  }
  if (!isRecord(changes)) {
    return { changes: null, error: 'request_failed' }
  }

  switch (changes.kind) {
    case 'frames': {
      if (!Array.isArray(changes.frames) || changes.frames.some((f) => !isRecord(f))) {
        return { changes: null, error: 'request_failed' }
      }
      const list = changes.frames
      const items: string[] = []
      const targets: WireChangeTarget[] = []
      for (const f of list.slice(0, MAX_CHANGE_ITEMS)) {
        const frameName = sanitizeLine(f.name, 100) || undefined
        const frameFile = sanitizeLine(f.file, 200) || undefined
        const label = frameName ?? frameFile ?? ''
        if (!label) continue
        items.push(label)
        targets.push({ label, frameFile, frameName })
      }
      return {
        changes: {
          from,
          to,
          kind: 'frames',
          count: list.length,
          items,
          targets,
          truncated: list.length > MAX_CHANGE_ITEMS,
        },
        error: null,
      }
    }
    case 'sections': {
      if (!Array.isArray(changes.sections) || changes.sections.some((s) => !isRecord(s))) {
        return { changes: null, error: 'request_failed' }
      }
      const list = changes.sections
      const items: string[] = []
      const targets: WireChangeTarget[] = []
      for (const s of list.slice(0, MAX_CHANGE_ITEMS)) {
        const rawHeading = sanitizeLine(s.heading, 80)
        const heading = rawHeading || 'Intro'
        const passages = nonNegInt(s.passages)
        const label = passages > 0 ? `${heading} (${passages})` : heading
        items.push(label)
        targets.push({ label, heading: rawHeading || undefined })
      }
      return {
        changes: {
          from,
          to,
          kind: 'sections',
          count: list.length,
          items,
          targets,
          truncated: list.length > MAX_CHANGE_ITEMS,
        },
        error: null,
      }
    }
    case 'slides': {
      if (!Array.isArray(changes.slides) || changes.slides.some((s) => !isRecord(s))) {
        return { changes: null, error: 'request_failed' }
      }
      const list = changes.slides
      const items: string[] = []
      const targets: WireChangeTarget[] = []
      for (const s of list.slice(0, MAX_CHANGE_ITEMS)) {
        const title = sanitizeLine(s.title, 80)
        const num = nonNegInt(s.number)
        const label = title ? `#${num} ${title}` : `#${num}`
        items.push(label)
        targets.push({ label, slideNumber: num >= 1 ? num : undefined })
      }
      return {
        changes: {
          from,
          to,
          kind: 'slides',
          count: list.length,
          items,
          targets,
          truncated: list.length > MAX_CHANGE_ITEMS,
        },
        error: null,
      }
    }
    case 'ranges': {
      if (!Array.isArray(changes.ranges) || changes.ranges.some((r) => !isRecord(r))) {
        return { changes: null, error: 'request_failed' }
      }
      const list = changes.ranges
      const items: string[] = []
      const targets: WireChangeTarget[] = []
      for (const r of list.slice(0, MAX_CHANGE_ITEMS)) {
        const sheet = sanitizeLine(r.sheet, 48)
        const range = sanitizeLine(r.range, 32)
        const label = sheet && range ? `${sheet}!${range}` : sheet || range
        if (!label) continue
        items.push(label)
        targets.push({ label, sheetName: sheet || undefined })
      }
      return {
        changes: {
          from,
          to,
          kind: 'ranges',
          count: list.length,
          items,
          targets,
          truncated: list.length > MAX_CHANGE_ITEMS,
        },
        error: null,
      }
    }
    case 'files': {
      if (!Array.isArray(changes.paths) || changes.paths.some((p) => typeof p !== 'string')) {
        return { changes: null, error: 'request_failed' }
      }
      const list = changes.paths
      const items: string[] = []
      const targets: WireChangeTarget[] = []
      for (const p of list.slice(0, MAX_CHANGE_ITEMS)) {
        const label = sanitizeLine(p, 120)
        if (!label) continue
        items.push(label)
        targets.push({ label })
      }
      return {
        changes: {
          from,
          to,
          kind: 'files',
          count: list.length,
          items,
          targets,
          truncated: list.length > MAX_CHANGE_ITEMS,
        },
        error: null,
      }
    }
    default:
      return { changes: null, error: 'request_failed' }
  }
}
