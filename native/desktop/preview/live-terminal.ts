// Only the live desktop owns a PTY. xterm parses the stream here, without a DOM,
// so neither VT control sequences nor a growing scrollback cross the UI pipe.
import { Buffer } from 'node:buffer'
import process from 'node:process'
import vm from 'node:vm'
import type { IBufferCell, IBufferLine, Terminal } from '@xterm/xterm'
import type { HostEvent, SessionSummary } from '@shared/agent-host'
import { createRedactor, REDACTED } from '@shared/log/redact'
import { TERMINAL_FLOW, terminalName, type TerminalInfo } from '@shared/terminal-host'
import { version } from '../../../package.json'
import { ProjectRegistry } from '../../../src/terminal-host/projects'
import { stripPasswordPromptSuffix } from '../../../src/terminal-host/sensitive-output'
import type { PtySpawn, TerminalManager } from '../../../src/terminal-host/terminals'
import type { ServiceContext } from './live-services'
import { sessionWorkspaceFolder } from './live-workspace-folder'
import { PreviewError } from './protocol'

interface Scope {
  id: number
  workspace: string
  baseProject: string
  session: string | null
}

interface BufferMatchSpan {
  row: number
  start: number
  end: number
}

interface BufferMatch {
  line: number
  col: number
  spans: BufferMatchSpan[]
}

type SearchTruncatedReason = 'timeout' | 'matches' | 'line' | null

interface TabSearch {
  query: string
  caseSensitive: boolean
  regex: boolean
  matches: BufferMatch[]
  current: number
  invalidRegex: boolean
  truncated: boolean
  truncatedReason: SearchTruncatedReason
  dirty: boolean
}

interface Tab extends Scope {
  info: TerminalInfo
  manager: TerminalManager
  screen: Terminal
  timer?: NodeJS.Timeout
  search?: TabSearch
  detached: boolean
  restarting: boolean
  restartScope?: Scope
}

const PORT = 'gpui'
const MAX_SEARCH_QUERY = 256
const MAX_SEARCH_REGEX = 128
const MAX_SEARCH_MATCHES = 1_500
const MAX_SEARCH_HIGHLIGHTS = 512
const MAX_SEARCH_LINE_CHARS = 8_192
const SEARCH_BUDGET_MS = 120
const REGEX_BUDGET_MS = 80
const redact = createRedactor()

// Static precompiled script executed inside a null-prototype vm context with code generation
// disabled so user regex patterns can be interrupted by V8 timeout without arbitrary eval.
const REGEX_EXEC_SCRIPT = new vm.Script(`(() => {
  const re = new RegExp(source, flags);
  let count = 0;
  for (let i = 0; i < lines.length; i++) {
    const text = lines[i];
    re.lastIndex = 0;
    let m;
    while ((m = re.exec(text)) !== null) {
      const len = m[0].length;
      if (len === 0) {
        re.lastIndex++;
        if (re.lastIndex > text.length) break;
        continue;
      }
      if (count >= maxMatches) {
        limitHit = true;
        return;
      }
      hits.push(i, m.index, m.index + len);
      count++;
    }
  }
})()`)

function shellEnvironment(): NodeJS.ProcessEnv {
  // Keep PATH, HOME and native shell discovery, without giving the PTY any
  // credential variables of the process that hosts the local agents.
  return Object.fromEntries(
    Object.entries(process.env).filter(
      ([key, value]) =>
        !/(?:api[_-]?key|secret|token|password|passwd|credential|private[_-]?key|access[_-]?key|authorization)/i.test(
          key,
        ) &&
        value !== undefined &&
        redact(value) === value,
    ),
  )
}

function activeWorkspaceOf(summary: SessionSummary): string | null {
  if (summary.archivedAt) return null
  return sessionWorkspaceFolder({
    projectPath: summary.projectPath,
    ...(summary.scratch ? { scratch: true } : {}),
    ...(summary.worktree ? { worktree: summary.worktree } : {}),
  })
}

function invalid(): never {
  throw new PreviewError('invalid_request')
}

function size(cols: unknown, rows: unknown): { cols: number; rows: number } {
  // Bound the number of cells in a single frame, even for a malformed client.
  if (
    typeof cols !== 'number' ||
    !Number.isInteger(cols) ||
    cols < 2 ||
    cols > 400 ||
    typeof rows !== 'number' ||
    !Number.isInteger(rows) ||
    rows < 1 ||
    rows > 160
  )
    invalid()
  return { cols, rows }
}

function summary({ info, screen }: Tab) {
  return {
    terminal: info.id,
    name: redact(info.name ?? info.shell),
    exitCode: info.exitCode,
    busy: info.busy,
    cols: screen.cols,
    rows: screen.rows,
  }
}

// Byte offsets match GPUI StyledText; a wide character consumes two xterm cells.
type Run = [row: number, start: number, end: number, fg: number, bg: number, bold: boolean]
type SearchHighlight = [row: number, start: number, end: number, active: boolean]

interface SearchFrame {
  total: number
  current: number
  invalidRegex: boolean
  truncated: boolean
  truncatedReason: SearchTruncatedReason
  highlights: SearchHighlight[]
}

interface SearchOutcome {
  matches: BufferMatch[]
  invalidRegex: boolean
  truncated: boolean
  truncatedReason: SearchTruncatedReason
}

interface PreparedLine {
  text: string
  segments: RowSegment[]
}

interface RowSegment {
  row: number
  charStart: number
  charEnd: number
  text: string
  displayedBytes: number
}

function readRowText(
  line: IBufferLine,
  cols: number,
  nextLine: IBufferLine | undefined,
  cell: IBufferCell,
  nextCell: IBufferCell,
): { joined: string; displayedBytes: number } {
  let raw = ''
  let bytes = 0
  let endCol = cols
  if (nextLine?.isWrapped && cols > 0) {
    const last = line.getCell(cols - 1, cell)
    const firstNext = nextLine.getCell(0, nextCell)
    if (
      last &&
      last.getWidth() === 1 &&
      last.getCode() === 0 &&
      last.getChars() === '' &&
      firstNext &&
      firstNext.getWidth() === 2
    ) {
      endCol = cols - 1
    }
  }
  for (let x = 0; x < endCol; x++) {
    const c = line.getCell(x, cell)
    if (!c || !c.getWidth()) continue
    const glyph = c.isInvisible() ? ' '.repeat(c.getWidth()) : c.getChars() || ' '
    raw += glyph
    bytes += Buffer.byteLength(glyph)
  }
  if (bytes > 4096) {
    return { joined: REDACTED, displayedBytes: Buffer.byteLength(REDACTED) }
  }
  const trimmed = raw.trimEnd()
  const joined = nextLine?.isWrapped ? raw : trimmed
  return { joined, displayedBytes: Buffer.byteLength(trimmed) }
}

function validateRegex(query: string, caseSensitive: boolean): { flags: string; valid: boolean } {
  const flags = caseSensitive ? 'g' : 'gi'
  try {
    new RegExp(query, flags)
    return { flags, valid: true }
  } catch {
    return { flags, valid: false }
  }
}

function escapeRegExp(query: string): string {
  return query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function truncationReason(
  timedOut: boolean,
  matchesTruncated: boolean,
  lineTruncated: boolean,
): SearchTruncatedReason {
  if (timedOut) return 'timeout'
  if (matchesTruncated) return 'matches'
  if (lineTruncated) return 'line'
  return null
}

function runBoundedRegex(
  source: string,
  flags: string,
  lines: readonly string[],
  maxMatches: number,
  timeoutMs: number,
): { hits: number[]; limitHit: boolean; timedOut: boolean } {
  const hits: number[] = []
  const sandbox = Object.assign(Object.create(null) as Record<string, unknown>, {
    source,
    flags,
    lines,
    maxMatches,
    hits,
    limitHit: false,
  })
  const context = vm.createContext(sandbox, {
    codeGeneration: { strings: false, wasm: false },
  })
  try {
    REGEX_EXEC_SCRIPT.runInContext(context, { timeout: Math.max(1, timeoutMs) })
    return { hits, limitHit: Boolean(sandbox.limitHit), timedOut: false }
  } catch (error) {
    if (
      error &&
      typeof error === 'object' &&
      'code' in error &&
      error.code === 'ERR_SCRIPT_EXECUTION_TIMEOUT'
    ) {
      return { hits, limitHit: Boolean(sandbox.limitHit), timedOut: true }
    }
    throw error
  }
}

function capPreparedSegments(
  segments: RowSegment[],
  safe: string,
  original: string,
  startRow: number,
  maxChars: number,
): { text: string; segments: RowSegment[]; truncated: boolean } {
  let truncated = false
  let text = safe
  if (text.length > maxChars) {
    text = text.slice(0, maxChars)
    truncated = true
  }
  if (safe !== original) {
    return {
      text,
      segments: [
        {
          row: startRow,
          charStart: 0,
          charEnd: text.length,
          text,
          displayedBytes: Buffer.byteLength(text),
        },
      ],
      truncated,
    }
  }
  if (!truncated) return { text, segments, truncated: false }
  const capped: RowSegment[] = []
  for (const seg of segments) {
    if (seg.charStart >= maxChars) break
    if (seg.charEnd <= maxChars) {
      capped.push(seg)
    } else {
      const keep = seg.text.slice(0, maxChars - seg.charStart)
      capped.push({
        row: seg.row,
        charStart: seg.charStart,
        charEnd: maxChars,
        text: keep,
        displayedBytes: Math.min(seg.displayedBytes, Buffer.byteLength(keep)),
      })
      break
    }
  }
  return { text, segments: capped, truncated: true }
}

function utf8Offset(text: string, utf16Index: number): number {
  if (utf16Index <= 0) return 0
  if (utf16Index >= text.length) return Buffer.byteLength(text)
  return Buffer.byteLength(text.slice(0, utf16Index))
}

function spansForRange(
  segments: readonly RowSegment[],
  startChar: number,
  endChar: number,
): BufferMatchSpan[] {
  const spans: BufferMatchSpan[] = []
  for (const seg of segments) {
    if (seg.charEnd <= startChar) continue
    if (seg.charStart >= endChar) break
    const localStart = Math.max(0, startChar - seg.charStart)
    const localEnd = Math.min(seg.text.length, endChar - seg.charStart)
    const start = Math.min(seg.displayedBytes, utf8Offset(seg.text, localStart))
    const end = Math.min(seg.displayedBytes, utf8Offset(seg.text, localEnd))
    if (end > start) {
      spans.push({ row: seg.row, start, end })
    }
  }
  return spans
}

// Search always runs on redacted logical lines so secrets masked by display()
// can never be matched or revealed through search counts or scroll positions.
// Plain text uses linear indexOf; regex executes inside a timeout-bounded vm context.
function findMatches(
  screen: Terminal,
  query: string,
  caseSensitive: boolean,
  regex: boolean,
): SearchOutcome {
  if (!query) {
    return { matches: [], invalidRegex: false, truncated: false, truncatedReason: null }
  }
  const regexSpec = regex ? validateRegex(query, caseSensitive) : null
  if (regexSpec && !regexSpec.valid) {
    return { matches: [], invalidRegex: true, truncated: false, truncatedReason: null }
  }

  const buffer = screen.buffer.active
  const totalLines = buffer.length
  const cols = screen.cols
  const cell = buffer.getNullCell()
  const nextCell = buffer.getNullCell()
  const matches: BufferMatch[] = []
  const deadline = Date.now() + SEARCH_BUDGET_MS
  const lowerQuery = caseSensitive ? query : query.toLowerCase()
  const redactedNeedleMatch = !regex
    ? (caseSensitive ? REDACTED : REDACTED.toLowerCase()).includes(lowerQuery)
    : true
  const regexLines: PreparedLine[] = []
  let privateKey = false
  let lineTruncated = false
  let matchesTruncated = false
  let timedOut = false
  let prevRaw: string | undefined
  let prevSafe = ''
  let row = 0

  while (row < totalLines) {
    if ((row & 63) === 0 && Date.now() > deadline) {
      timedOut = true
      break
    }
    const startRow = row
    const segments: RowSegment[] = []
    let original = ''
    let rawOverflow = false
    let lineHasBegin = false
    let lineHasEnd = false
    const maxCollect = MAX_SEARCH_LINE_CHARS + 512

    while (row < totalLines) {
      const line = buffer.getLine(row)
      if (!line) break
      if (row > startRow && !line.isWrapped) break
      const next = row + 1 < totalLines ? buffer.getLine(row + 1) : undefined
      const { joined, displayedBytes } = readRowText(line, cols, next, cell, nextCell)
      if (original.length < maxCollect) {
        const remaining = maxCollect - original.length
        const piece = joined.length > remaining ? joined.slice(0, remaining) : joined
        if (piece.length < joined.length) rawOverflow = true
        const charStart = original.length
        original += piece
        segments.push({
          row,
          charStart,
          charEnd: original.length,
          text: piece,
          displayedBytes: Math.min(displayedBytes, Buffer.byteLength(piece)),
        })
      } else {
        rawOverflow = true
      }
      if (joined.includes('PRIVATE KEY-----')) {
        if (/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(joined)) lineHasBegin = true
        if (/-----END [A-Z0-9 ]*PRIVATE KEY-----/.test(joined)) lineHasEnd = true
      }
      row++
    }

    if (rawOverflow) lineTruncated = true
    if (!original) {
      if (lineHasBegin) privateKey = true
      if (lineHasEnd) privateKey = false
      continue
    }
    if (original.includes('PRIVATE KEY-----')) {
      if (/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(original)) lineHasBegin = true
      if (/-----END [A-Z0-9 ]*PRIVATE KEY-----/.test(original)) lineHasEnd = true
    }
    if (lineHasBegin) privateKey = true
    const inPrivateKey = privateKey
    if (lineHasEnd) privateKey = false

    let safe: string
    if (inPrivateKey) {
      if (!redactedNeedleMatch) continue
      safe = REDACTED
    } else if (!regex) {
      if (original.length > MAX_SEARCH_LINE_CHARS) lineTruncated = true
      const rawHay = caseSensitive ? original : original.toLowerCase()
      if (!redactedNeedleMatch && !rawHay.includes(lowerQuery)) continue
      if (original === prevRaw) {
        safe = prevSafe
      } else {
        safe = redact(stripPasswordPromptSuffix(original).text)
        prevRaw = original
        prevSafe = safe
      }
    } else {
      if (original === prevRaw) {
        safe = prevSafe
      } else {
        safe = redact(stripPasswordPromptSuffix(original).text)
        prevRaw = original
        prevSafe = safe
      }
    }

    const prepared = capPreparedSegments(segments, safe, original, startRow, MAX_SEARCH_LINE_CHARS)
    if (prepared.truncated) lineTruncated = true
    if (!prepared.text) continue

    if (regex) {
      regexLines.push({ text: prepared.text, segments: prepared.segments })
      continue
    }

    const hay = caseSensitive ? prepared.text : prepared.text.toLowerCase()
    if (hay.length === prepared.text.length) {
      let pos = 0
      while (pos <= hay.length - lowerQuery.length) {
        const idx = hay.indexOf(lowerQuery, pos)
        if (idx < 0) break
        if (matches.length >= MAX_SEARCH_MATCHES) {
          matchesTruncated = true
          break
        }
        const spans = spansForRange(prepared.segments, idx, idx + lowerQuery.length)
        const first = spans[0]
        if (first) {
          matches.push({ line: first.row, col: first.start, spans })
        }
        pos = idx + Math.max(1, lowerQuery.length)
      }
      if (matchesTruncated) break
    } else {
      // Rare Unicode case-folding length change: fall back to bounded vm literal regex.
      const remainingMs = Math.min(REGEX_BUDGET_MS, deadline - Date.now())
      if (remainingMs <= 0) {
        timedOut = true
        break
      }
      const res = runBoundedRegex(
        escapeRegExp(query),
        'gi',
        [prepared.text],
        MAX_SEARCH_MATCHES - matches.length,
        remainingMs,
      )
      for (let k = 0; k + 2 < res.hits.length; k += 3) {
        const spans = spansForRange(prepared.segments, res.hits[k + 1]!, res.hits[k + 2]!)
        const first = spans[0]
        if (first) matches.push({ line: first.row, col: first.start, spans })
      }
      if (res.limitHit) {
        matchesTruncated = true
        break
      }
      if (res.timedOut) {
        timedOut = true
        break
      }
    }
  }

  if (regex && regexSpec && !timedOut && regexLines.length > 0) {
    const remainingMs = Math.min(REGEX_BUDGET_MS, deadline - Date.now())
    if (remainingMs <= 0) {
      timedOut = true
    } else {
      const res = runBoundedRegex(
        query,
        regexSpec.flags,
        regexLines.map((l) => l.text),
        MAX_SEARCH_MATCHES,
        remainingMs,
      )
      for (let k = 0; k + 2 < res.hits.length; k += 3) {
        const lineEntry = regexLines[res.hits[k]!]
        if (!lineEntry) continue
        const spans = spansForRange(lineEntry.segments, res.hits[k + 1]!, res.hits[k + 2]!)
        const first = spans[0]
        if (first) matches.push({ line: first.row, col: first.start, spans })
      }
      if (res.limitHit) matchesTruncated = true
      if (res.timedOut) timedOut = true
    }
  }

  const reason = truncationReason(timedOut, matchesTruncated, lineTruncated)
  return {
    matches,
    invalidRegex: false,
    truncated: reason !== null,
    truncatedReason: reason,
  }
}

function pickViewportMatch(screen: Terminal, matches: readonly BufferMatch[]): number {
  const viewTop = screen.buffer.active.viewportY
  const viewBottom = viewTop + screen.rows
  for (let i = matches.length - 1; i >= 0; i--) {
    const line = matches[i]!.line
    if (line >= viewTop && line < viewBottom) return i
  }
  return matches.length - 1
}

function preserveMatchIndex(
  screen: Terminal,
  matches: readonly BufferMatch[],
  anchor: { line: number; col: number; index: number } | null,
): number {
  if (!anchor) return pickViewportMatch(screen, matches)
  const exact = matches.findIndex((m) => m.line === anchor.line && m.col === anchor.col)
  if (exact >= 0) return exact
  let best = -1
  let bestDist = Infinity
  for (let i = 0; i < matches.length; i++) {
    const m = matches[i]!
    if (m.line !== anchor.line) continue
    const dist = Math.abs(m.col - anchor.col)
    if (dist < bestDist) {
      bestDist = dist
      best = i
    }
  }
  if (best >= 0) return best
  return Math.max(0, Math.min(anchor.index, matches.length - 1))
}

function scrollToMatch(screen: Terminal, match: BufferMatch | undefined): void {
  if (!match) return
  const buffer = screen.buffer.active
  const viewTop = buffer.viewportY
  const viewBottom = viewTop + screen.rows
  if (match.line < viewTop || match.line >= viewBottom) {
    const target = Math.max(0, Math.min(buffer.baseY, match.line - Math.floor(screen.rows / 2)))
    screen.scrollToLine(target)
  }
}

function projectSearch(screen: Terminal, lines: readonly string[], search: TabSearch): SearchFrame {
  if (search.dirty) {
    const prev = search.current >= 0 ? search.matches[search.current] : undefined
    const anchor = prev ? { line: prev.line, col: prev.col, index: search.current } : null
    const { matches, invalidRegex, truncated, truncatedReason } = findMatches(
      screen,
      search.query,
      search.caseSensitive,
      search.regex,
    )
    search.matches = matches
    search.invalidRegex = invalidRegex
    search.truncated = truncated
    search.truncatedReason = truncatedReason
    search.current =
      invalidRegex || matches.length === 0 ? -1 : preserveMatchIndex(screen, matches, anchor)
    search.dirty = false
  }
  const top = screen.buffer.active.viewportY
  const bottom = top + lines.length
  const highlights: SearchHighlight[] = []
  const pushMatch = (match: BufferMatch, active: boolean) => {
    for (const span of match.spans) {
      if (span.row < top || span.row >= bottom) continue
      const y = span.row - top
      const maxBytes = Buffer.byteLength(lines[y] ?? '')
      const start = Math.min(maxBytes, span.start)
      const end = Math.min(maxBytes, span.end)
      if (end > start) {
        highlights.push([y, start, end, active])
      }
    }
  }
  if (search.current >= 0 && search.matches[search.current]) {
    pushMatch(search.matches[search.current]!, true)
  }
  for (let i = 0; i < search.matches.length && highlights.length < MAX_SEARCH_HIGHLIGHTS; i++) {
    if (i === search.current) continue
    pushMatch(search.matches[i]!, false)
  }
  highlights.sort((a, b) => a[0] - b[0] || a[1] - b[1] || Number(a[3]) - Number(b[3]))
  return {
    total: search.matches.length,
    current: search.current >= 0 ? search.current + 1 : 0,
    invalidRegex: search.invalidRegex,
    truncated: search.truncated,
    truncatedReason: search.truncatedReason,
    highlights,
  }
}

// The first 16 indices are theme tokens. Send explicit RGB colours above
// the palette range, including the xterm 6x6x6 colour cube and greyscale.
function color(value: number, rgb: boolean): number {
  if (rgb) return value + 256
  if (value < 16) return value
  if (value >= 232) return (8 + (value - 232) * 10) * 0x010101 + 256
  const n = value - 16
  const channel = (i: number): number => (i === 0 ? 0 : 55 + 40 * i)
  return (
    (channel(Math.floor(n / 36)) << 16) +
    (channel(Math.floor(n / 6) % 6) << 8) +
    channel(n % 6) +
    256
  )
}

function display(screen: Terminal, search?: TabSearch) {
  const buffer = screen.buffer.active
  const top = buffer.viewportY
  const lines: string[] = []
  const runs: Run[] = []
  const cell = buffer.getNullCell()
  for (let y = 0; y < screen.rows; y++) {
    const line = buffer.getLine(top + y)
    let text = ''
    let bytes = 0
    let run: Run | undefined
    for (let x = 0; line && x < screen.cols; x++) {
      const c = line.getCell(x, cell)
      if (!c || !c.getWidth()) continue
      const glyph = c.isInvisible() ? ' '.repeat(c.getWidth()) : c.getChars() || ' '
      text += glyph
      const start = bytes
      bytes += Buffer.byteLength(glyph)
      let fg = c.isFgDefault() ? -1 : color(c.getFgColor(), c.isFgRGB())
      let bg = c.isBgDefault() ? -1 : color(c.getBgColor(), c.isBgRGB())
      if (c.isInverse()) [fg, bg] = [bg < 0 ? 0 : bg, fg < 0 ? 7 : fg]
      const bold = !!c.isBold()
      if (fg < 0 && bg < 0 && !bold) continue
      if (run && run[2] === start && run[3] === fg && run[4] === bg && run[5] === bold) {
        run[2] = bytes
      } else if (runs.length < 4096) {
        run = [y, start, bytes, fg, bg, bold]
        runs.push(run)
      }
    }
    // A single cell can contain an arbitrary run of combining characters.
    lines.push(bytes > 4096 ? REDACTED : text.trimEnd())
  }
  // Mask the logical line before splitting it back into screen rows: a secret
  // can span a soft wrap, a colour change or several PTY callbacks.
  let privateKey = false
  const redactedRows = new Set<number>()
  for (let i = 0; i < lines.length;) {
    let end = i + 1
    while (end < lines.length && buffer.getLine(top + end)?.isWrapped) end++
    let prefix = ''
    if (i === 0) {
      let start = top
      while (
        start > 0 &&
        top - start < 128 &&
        buffer.getLine(start)?.isWrapped &&
        prefix.length < 4096
      ) {
        prefix = (buffer.getLine(--start)?.translateToString(true) ?? '') + prefix
      }
      if (buffer.getLine(start)?.isWrapped) {
        lines.fill(REDACTED, i, end)
        for (let r = i; r < end; r++) redactedRows.add(r)
        i = end
        continue
      }
    }
    const original = prefix + lines.slice(i, end).join('')
    if (/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(original)) privateKey = true
    const safe = privateKey ? REDACTED : redact(stripPasswordPromptSuffix(original).text)
    if (/-----END [A-Z0-9 ]*PRIVATE KEY-----/.test(original)) privateKey = false
    if (safe !== original) {
      lines[i] = prefix ? REDACTED : safe
      lines.fill('', i + 1, end)
      for (let r = i; r < end; r++) redactedRows.add(r)
    }
    i = end
  }
  const safeRuns = redactedRows.size > 0 ? runs.filter((r) => !redactedRows.has(r[0])) : runs
  return {
    lines,
    runs: safeRuns,
    top,
    base: buffer.baseY,
    cursorX: buffer.cursorX,
    cursorY: buffer.baseY + buffer.cursorY - top,
    applicationCursor: screen.modes.applicationCursorKeysMode,
    bracketedPaste: screen.modes.bracketedPasteMode,
    ...(search ? { search: projectSearch(screen, lines, search) } : {}),
  }
}

export class TerminalService {
  private readonly tabs = new Map<string, Tab>()
  private readonly opening = new Set<Scope>()
  private readonly stopping = new Set<Promise<void>>()
  private lastDetachedBusy = 0
  private closed = false

  constructor(private readonly ctx: ServiceContext) {}

  protected async loadPty(): Promise<PtySpawn> {
    const { loadNodePty } = await import('../../../src/terminal-host/pty-loader')
    return loadNodePty(process.platform)
  }

  private session(id: number): string | null {
    try {
      return this.ctx.session(id)
    } catch (error) {
      if (error instanceof PreviewError && error.code === 'session_not_started') return null
      throw error
    }
  }

  private matchesWorkspace(id: number, expected: string): boolean {
    try {
      return this.ctx.workspace(id, expected) === expected
    } catch {
      return false
    }
  }

  private isDetachedDraft(tab: Tab): boolean {
    return tab.session === null && (tab.detached || !this.matchesWorkspace(tab.id, tab.workspace))
  }

  private countDetachedBusy(): number {
    let busy = 0
    for (const tab of this.tabs.values()) {
      if (tab.info.exitCode === null && tab.info.busy && this.isDetachedDraft(tab)) {
        busy++
      }
    }
    return busy
  }

  private syncDetachedBusy(): void {
    if (this.closed) return
    const busyCount = this.countDetachedBusy()
    if (busyCount === this.lastDetachedBusy) return
    this.lastDetachedBusy = busyCount
    this.ctx.emit(0, { action: 'background', busyCount })
  }

  protected onTabInfo(info: TerminalInfo): void {
    const tab = this.tabs.get(info.id)
    if (!tab) return
    tab.info = info
    if (info.exitCode !== null && this.isDetachedDraft(tab)) {
      this.stop(tab)
      return
    }
    this.syncDetachedBusy()
    this.schedule(tab)
  }

  private schedule(tab: Tab): void {
    if (tab.timer || this.closed) return
    tab.timer = setTimeout(() => {
      tab.timer = undefined
      if (
        this.closed ||
        this.tabs.get(tab.info.id) !== tab ||
        tab.detached ||
        this.session(tab.id) !== tab.session ||
        !this.matchesWorkspace(tab.id, tab.workspace)
      )
        return
      this.ctx.emit(tab.id, {
        action: 'screen',
        project: tab.workspace,
        session: tab.session,
        ...summary(tab),
        ...display(tab.screen, tab.search),
      })
    }, 16)
  }

  private stop(tab: Tab): void {
    this.tabs.delete(tab.info.id)
    clearTimeout(tab.timer)
    tab.screen.dispose()
    tab.manager.kill(tab.info.id)
    tab.manager.dispose()
    this.syncDetachedBusy()
  }

  private async create(scope: Scope, dimensions: { cols: number; rows: number }): Promise<Tab> {
    const [{ Terminal }, { TerminalManager }, { killWindowsProcessTree }, unicode] =
      await Promise.all([
        import('@xterm/xterm'),
        import('../../../src/terminal-host/terminals'),
        import('../../../src/terminal-host/windows-kill'),
        import('./unicode-provider'),
      ])
    if (!this.opening.has(scope)) throw new PreviewError('session_closed')
    const projects = new ProjectRegistry(process.platform)
    projects.set([scope.workspace])
    const screen = new Terminal({
      ...dimensions,
      scrollback: TERMINAL_FLOW.scrollback,
      allowProposedApi: true,
      logLevel: 'off',
    })
    screen.unicode.register(unicode.MODERN_UNICODE_PROVIDER)
    screen.unicode.activeVersion = unicode.MODERN_UNICODE_VERSION
    // Each manager has exactly one registered root. An in-flight create for
    // another project cannot change its project registry or inherit its port.
    let createdTab: Tab | undefined
    const manager = new TerminalManager({
      platform: process.platform,
      appVersion: version,
      env: shellEnvironment(),
      projects,
      loadPty: async () => {
        const spawn = await this.loadPty()
        const activeScope = createdTab ? createdTab.restartScope : scope
        if (!activeScope || !this.opening.has(activeScope)) throw new PreviewError('session_closed')
        return spawn
      },
      killWindowsTree: (pid) => {
        const task = killWindowsProcessTree(pid)
        this.stopping.add(task)
        return task.finally(() => this.stopping.delete(task))
      },
      sink: {
        data: (id, data) => {
          screen.write(data, () => {
            const tab = this.tabs.get(id)
            if (!tab) return
            if (tab.search) tab.search.dirty = true
            manager.ack(PORT, id, data.length)
            this.schedule(tab)
          })
        },
        info: (info) => {
          this.onTabInfo(info)
        },
        // This local port stays attached until it is explicitly destroyed.
        replay: () => {},
        removed: () => {},
      },
    })
    try {
      const info = await manager.create(PORT, {
        projectPath: scope.workspace,
        ...dimensions,
        ...(scope.session === null ? {} : { sessionId: scope.session }),
      })
      if (
        !this.opening.has(scope) ||
        this.session(scope.id) !== scope.session ||
        !this.matchesWorkspace(scope.id, scope.workspace)
      )
        throw new PreviewError('session_closed')
      const tab: Tab = { ...scope, screen, manager, info, detached: false, restarting: false }
      createdTab = tab
      this.tabs.set(info.id, tab)
      // Reply to terminal status queries (notably PSReadLine's cursor probe).
      screen.onData((reply) => {
        if (
          this.tabs.has(info.id) &&
          tab.info.exitCode === null &&
          reply.startsWith('\x1b[') &&
          /^[?>\d;]+[Rcn]$/.test(reply.slice(2))
        )
          manager.input(info.id, reply)
      })
      this.schedule(tab)
      return tab
    } catch {
      screen.dispose()
      manager.dispose()
      if (!this.opening.has(scope)) throw new PreviewError('session_closed')
      throw new PreviewError('create_failed')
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
      invalid()
    const raw = data as Record<string, unknown>
    const { action, terminal } = raw
    const fields = (...keys: string[]): void => {
      if (
        Object.keys(raw).some((key) => key !== 'action' && key !== 'project' && !keys.includes(key))
      )
        invalid()
    }
    try {
      const session = this.session(id)
      if (action === 'list' || action === 'create') {
        fields(...(action === 'create' ? ['cols', 'rows'] : []))
        const workspace = this.ctx.workspace(id, raw.project)
        const header = { project: workspace, session, action }
        const dimensions = action === 'create' ? size(raw.cols, raw.rows) : null
        const scope: Scope = { id, workspace, baseProject: workspace, session }
        this.opening.add(scope)
        try {
          if (session !== null) {
            const result = await this.ctx.port.request('sessions.summary', { sessionId: session })
            const summaryRow = result?.summary ?? null
            if (
              !summaryRow ||
              summaryRow.id !== session ||
              activeWorkspaceOf(summaryRow) !== workspace
            )
              throw new PreviewError('operation_restricted')
            scope.baseProject = summaryRow.projectPath || workspace
          }
          if (
            !this.opening.has(scope) ||
            this.session(id) !== session ||
            !this.matchesWorkspace(id, workspace)
          )
            throw new PreviewError('session_closed')
          if (dimensions) {
            const tab = await this.create(scope, dimensions)
            return { ...header, tab: summary(tab) }
          }
        } finally {
          this.opening.delete(scope)
        }
        const tabs = []
        let reclaimedCount = 0
        for (const tab of [...this.tabs.values()]) {
          if (session === null) {
            if (tab.session !== null || tab.workspace !== workspace) continue
            if (tab.id !== id || tab.detached) {
              if (!this.isDetachedDraft(tab)) continue
              if (tab.info.exitCode !== null) {
                this.stop(tab)
                continue
              }
              tab.id = id
              tab.detached = false
              tab.baseProject = scope.baseProject
              reclaimedCount++
            }
            tabs.push(summary(tab))
            this.schedule(tab)
            continue
          }
          if (tab.id !== id) continue
          if (tab.workspace !== workspace) {
            if (tab.session === null) {
              // Keep main-project draft PTYs alive in background for later reclaim by a local draft
              // of the same project; never mix them into the worktree session or kill running commands.
              if (tab.info.exitCode !== null) {
                this.stop(tab)
              } else {
                tab.detached = true
                clearTimeout(tab.timer)
                tab.timer = undefined
              }
            } else if (tab.session === session) {
              // A bound session whose active workspace moved drops its old-workspace tabs cleanly.
              this.stop(tab)
              this.ctx.emit(tab.id, {
                action: 'removed',
                project: tab.workspace,
                session: tab.session,
                terminal: tab.info.id,
              })
            }
            continue
          }
          if (tab.session === null && !tab.detached) {
            await tab.manager.assign(workspace, session)
            tab.session = session
            tab.baseProject = scope.baseProject
          }
          if (tab.session !== session || tab.detached) continue
          tabs.push(summary(tab))
          this.schedule(tab)
        }
        let preservedDraftCount = 0
        if (session !== null) {
          for (const tab of this.tabs.values()) {
            if (
              tab.baseProject === scope.baseProject &&
              tab.workspace !== workspace &&
              tab.info.exitCode === null &&
              this.isDetachedDraft(tab)
            ) {
              preservedDraftCount++
            }
          }
        }
        this.syncDetachedBusy()
        return { ...header, tabs, preservedDraftCount, reclaimedCount }
      }
      if (
        typeof action !== 'string' ||
        !['input', 'resize', 'scroll', 'search', 'rename', 'restart', 'kill'].includes(action)
      )
        invalid()
      if (typeof terminal !== 'string' || !terminal || terminal.length > 128) invalid()
      let workspace: string
      if (action === 'kill') {
        fields('terminal')
        try {
          workspace = this.ctx.workspace(id, raw.project)
        } catch (error) {
          const existing = this.tabs.get(terminal)
          if (
            existing &&
            !existing.detached &&
            existing.id === id &&
            existing.session === session &&
            typeof raw.project === 'string' &&
            existing.workspace === raw.project
          ) {
            this.stop(existing)
            return { project: existing.workspace, session, action, terminal }
          }
          throw error
        }
      } else {
        workspace = this.ctx.workspace(id, raw.project)
      }
      const header = { project: workspace, session, action }
      const tab = this.tabs.get(terminal)
      if (
        !tab ||
        tab.detached ||
        tab.id !== id ||
        tab.workspace !== workspace ||
        tab.session !== session
      )
        throw new PreviewError('not_found')
      switch (action) {
        case 'input': {
          fields('terminal', 'text')
          const text = raw.text
          if (
            typeof text !== 'string' ||
            !text ||
            /[\ud800-\udfff]/u.test(text) ||
            Buffer.byteLength(text) > TERMINAL_FLOW.maxInputBytes
          )
            invalid()
          if (tab.info.exitCode !== null) throw new PreviewError('session_closed')
          if (tab.screen.buffer.active.viewportY !== tab.screen.buffer.active.baseY) {
            tab.screen.scrollToBottom()
            this.schedule(tab)
          }
          tab.manager.input(terminal, text)
          break
        }
        case 'resize': {
          fields('terminal', 'cols', 'rows')
          const { cols, rows } = size(raw.cols, raw.rows)
          tab.manager.resize(terminal, cols, rows)
          tab.screen.resize(cols, rows)
          if (tab.search) tab.search.dirty = true
          this.schedule(tab)
          break
        }
        case 'scroll': {
          fields('terminal', 'lines')
          const lines = raw.lines
          if (
            typeof lines !== 'number' ||
            !Number.isInteger(lines) ||
            Math.abs(lines) > TERMINAL_FLOW.scrollback
          )
            invalid()
          tab.screen.scrollLines(lines)
          this.schedule(tab)
          break
        }
        case 'search': {
          fields('terminal', 'query', 'caseSensitive', 'regex', 'direction')
          const { query, caseSensitive = false, regex = false, direction = 'current' } = raw
          if (
            typeof query !== 'string' ||
            query.length > MAX_SEARCH_QUERY ||
            /[\ud800-\udfff]/u.test(query) ||
            typeof caseSensitive !== 'boolean' ||
            typeof regex !== 'boolean' ||
            (regex && query.length > MAX_SEARCH_REGEX) ||
            (direction !== 'current' && direction !== 'next' && direction !== 'prev')
          )
            invalid()
          if (!query) {
            tab.search = undefined
            this.schedule(tab)
            return {
              ...header,
              terminal,
              total: 0,
              current: 0,
              invalidRegex: false,
              truncated: false,
              truncatedReason: null,
            }
          }
          const existing = tab.search
          const sameQuery =
            existing !== undefined &&
            existing.query === query &&
            existing.caseSensitive === caseSensitive &&
            existing.regex === regex
          let activeSearch: TabSearch
          if (!sameQuery || existing.dirty) {
            const prev =
              sameQuery && existing.current >= 0
                ? { match: existing.matches[existing.current], index: existing.current }
                : null
            const anchor = prev?.match
              ? { line: prev.match.line, col: prev.match.col, index: prev.index }
              : null
            const { matches, invalidRegex, truncated, truncatedReason } = findMatches(
              tab.screen,
              query,
              caseSensitive,
              regex,
            )
            let current = -1
            if (!invalidRegex && matches.length > 0) {
              if (sameQuery && direction !== 'current') {
                const base = preserveMatchIndex(tab.screen, matches, anchor)
                const delta = direction === 'prev' ? -1 : 1
                current = (base + delta + matches.length) % matches.length
              } else {
                current = pickViewportMatch(tab.screen, matches)
              }
            }
            activeSearch = {
              query,
              caseSensitive,
              regex,
              matches,
              current,
              invalidRegex,
              truncated,
              truncatedReason,
              dirty: false,
            }
            tab.search = activeSearch
          } else {
            activeSearch = existing
            if (
              direction !== 'current' &&
              !activeSearch.invalidRegex &&
              activeSearch.matches.length > 0
            ) {
              const count = activeSearch.matches.length
              const delta = direction === 'prev' ? -1 : 1
              activeSearch.current =
                activeSearch.current < 0 ? 0 : (activeSearch.current + delta + count) % count
            }
          }
          if (activeSearch.current >= 0) {
            scrollToMatch(tab.screen, activeSearch.matches[activeSearch.current])
          }
          this.schedule(tab)
          return {
            ...header,
            terminal,
            total: activeSearch.matches.length,
            current: activeSearch.current >= 0 ? activeSearch.current + 1 : 0,
            invalidRegex: activeSearch.invalidRegex,
            truncated: activeSearch.truncated,
            truncatedReason: activeSearch.truncatedReason,
          }
        }
        case 'rename': {
          fields('terminal', 'name')
          if (typeof raw.name !== 'string' || /[\p{Cc}\ud800-\udfff]/u.test(raw.name)) invalid()
          if ('problem' in terminalName(raw.name)) invalid()
          tab.manager.rename(terminal, raw.name)
          break
        }
        case 'restart': {
          fields('terminal')
          if (tab.info.exitCode === null || tab.restarting) {
            throw new PreviewError('operation_restricted')
          }
          const scope: Scope = {
            id,
            workspace,
            baseProject: tab.baseProject,
            session,
          }
          tab.restarting = true
          tab.restartScope = scope
          this.opening.add(scope)
          try {
            if (session !== null) {
              const result = await this.ctx.port.request('sessions.summary', { sessionId: session })
              const summaryRow = result?.summary ?? null
              if (
                !summaryRow ||
                summaryRow.id !== session ||
                activeWorkspaceOf(summaryRow) !== workspace
              )
                throw new PreviewError('operation_restricted')
              tab.baseProject = summaryRow.projectPath || workspace
              scope.baseProject = tab.baseProject
            }
            const dirCheck = new ProjectRegistry(process.platform)
            dirCheck.set([workspace])
            const matched = await dirCheck.match(workspace)
            if (!matched) throw new PreviewError('create_failed')
            if (
              this.closed ||
              !this.opening.has(scope) ||
              this.tabs.get(terminal) !== tab ||
              tab.detached ||
              tab.id !== id ||
              tab.workspace !== workspace ||
              this.session(id) !== session ||
              !this.matchesWorkspace(id, workspace)
            )
              throw new PreviewError('session_closed')
            let restarted: TerminalInfo
            try {
              restarted = await tab.manager.restart(terminal)
            } catch {
              if (!this.opening.has(scope) || this.closed || this.tabs.get(terminal) !== tab) {
                throw new PreviewError('session_closed')
              }
              throw new PreviewError('create_failed')
            }
            if (
              this.closed ||
              !this.opening.has(scope) ||
              this.tabs.get(terminal) !== tab ||
              tab.detached ||
              tab.id !== id ||
              tab.workspace !== workspace ||
              this.session(id) !== session ||
              !this.matchesWorkspace(id, workspace)
            ) {
              if (this.tabs.get(terminal) === tab) {
                this.stop(tab)
              } else {
                tab.manager.kill(terminal)
                tab.manager.dispose()
              }
              throw new PreviewError('session_closed')
            }
            tab.info = restarted
            tab.screen.reset()
            if (tab.search) tab.search.dirty = true
            this.syncDetachedBusy()
            this.schedule(tab)
            return { ...header, terminal, tab: summary(tab) }
          } finally {
            this.opening.delete(scope)
            tab.restartScope = undefined
            tab.restarting = false
          }
        }
        case 'kill':
          fields('terminal')
          this.stop(tab)
          break
        default:
          invalid()
      }
      return { ...header, terminal }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  receive(event: HostEvent): void {
    if (
      event.type !== 'session.removed' &&
      event.type !== 'session.summary' &&
      event.type !== 'projects.changed'
    )
      return
    const ended = (scope: Scope): boolean => {
      if (event.type === 'session.removed') return scope.session === event.sessionId
      if (event.type === 'session.summary') {
        if (scope.session !== event.summary.id) return false
        const nextWorkspace = activeWorkspaceOf(event.summary)
        if (nextWorkspace !== scope.workspace) return true
        if (event.summary.projectPath) scope.baseProject = event.summary.projectPath
        return false
      }
      return !event.projects.some(
        (p) => p.path === scope.baseProject && !p.archivedAt && !p.missing,
      )
    }
    for (const scope of [...this.opening]) {
      if (ended(scope)) this.opening.delete(scope)
    }
    for (const tab of [...this.tabs.values()]) {
      if (ended(tab)) {
        const detached = this.isDetachedDraft(tab)
        this.stop(tab)
        if (!detached) {
          this.ctx.emit(tab.id, {
            action: 'removed',
            project: tab.workspace,
            session: tab.session,
            terminal: tab.info.id,
          })
        }
      }
    }
    this.syncDetachedBusy()
  }

  async close(): Promise<void> {
    this.closed = true
    this.lastDetachedBusy = 0
    this.opening.clear()
    for (const tab of this.tabs.values()) this.stop(tab)
    await Promise.all(this.stopping)
  }
}
