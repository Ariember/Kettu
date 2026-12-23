// Shared screen projection, redacted scrollback search, and request validation
// helpers used by both local TerminalService and outbound RemoteTerminalService.
// Pure in-memory parsing only: never touches local PTYs, processes, or disk.
import { Buffer } from 'node:buffer'
import process from 'node:process'
import vm from 'node:vm'
import type { SessionSummary } from '@shared/agent-host'
import { createRedactor, REDACTED } from '@shared/log/redact'
import type { Platform } from '@shared/platform'
import { TERMINAL_FLOW, type TerminalInfo } from '@shared/terminal-host'
import { stripPasswordPromptSuffix } from '../../../src/terminal-host/sensitive-output'
import { RustTerminal } from './live-terminal-native'
import { sessionWorkspaceFolder } from './live-workspace-folder'
import { PreviewError } from './protocol'

export type Terminal = RustTerminal

export interface BufferMatchSpan {
  row: number
  start: number
  end: number
}

export interface BufferMatch {
  line: number
  col: number
  spans: BufferMatchSpan[]
}

export type SearchTruncatedReason = 'timeout' | 'matches' | 'line' | null

export interface TabSearch {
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

// Byte offsets match GPUI StyledText; a wide character consumes two terminal cells.
export type Run = [row: number, start: number, end: number, fg: number, bg: number, bold: boolean]
export type SearchHighlight = [row: number, start: number, end: number, active: boolean]

export interface SearchFrame {
  total: number
  current: number
  invalidRegex: boolean
  truncated: boolean
  truncatedReason: SearchTruncatedReason
  highlights: SearchHighlight[]
}

export interface SearchSummary {
  total: number
  current: number
  invalidRegex: boolean
  truncated: boolean
  truncatedReason: SearchTruncatedReason
}

export interface SearchParams {
  query: string
  caseSensitive: boolean
  regex: boolean
  direction: 'current' | 'next' | 'prev'
}

export type TerminalOpener = 'user' | 'reply' | 'agent'
export type TerminalControlKind = 'idle' | 'agent' | 'you' | 'asks'

export interface TerminalTabSummary {
  terminal: string
  name: string
  title?: string
  exitCode: number | null
  busy: boolean
  cols: number
  rows: number
  createdAt?: number
  opener?: TerminalOpener
  ownerAgentId?: string | null
  agentAllowed?: boolean
  agentAsks?: boolean
  control?: TerminalControlKind
  waitingPassword?: boolean
  localUrl?: string | null
  signIn?: boolean
}

export interface TerminalScreenFrame {
  lines: string[]
  runs: Run[]
  top: number
  base: number
  cursorX: number
  cursorY: number
  applicationCursor: boolean
  bracketedPaste: boolean
  search?: SearchFrame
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

export const MAX_TERMINAL_ID = 128
export const MAX_SEARCH_QUERY = 256
export const MAX_SEARCH_REGEX = 128
export const DEFAULT_TERMINAL_COLS = 80
export const DEFAULT_TERMINAL_ROWS = 24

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

export function redactTerminalText(value: string): string {
  return redact(value)
}

export function activeWorkspaceOf(
  summary: SessionSummary,
  targetPlatform: Platform = process.platform,
): string | null {
  if (summary.archivedAt) return null
  return sessionWorkspaceFolder(
    {
      projectPath: summary.projectPath,
      ...(summary.scratch ? { scratch: true } : {}),
      ...(summary.worktree ? { worktree: summary.worktree } : {}),
    },
    targetPlatform,
  )
}

export function invalidTerminalRequest(): never {
  throw new PreviewError('invalid_request')
}

export function checkTerminalFields(raw: Record<string, unknown>, ...keys: string[]): void {
  if (
    Object.keys(raw).some((key) => key !== 'action' && key !== 'project' && !keys.includes(key))
  ) {
    invalidTerminalRequest()
  }
}

export function parseTerminalId(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > MAX_TERMINAL_ID) {
    invalidTerminalRequest()
  }
  return value
}

export function parseTerminalSize(cols: unknown, rows: unknown): { cols: number; rows: number } {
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
  ) {
    invalidTerminalRequest()
  }
  return { cols, rows }
}

export function parseTerminalInput(text: unknown): string {
  if (
    typeof text !== 'string' ||
    !text ||
    /[\ud800-\udfff]/u.test(text) ||
    Buffer.byteLength(text) > TERMINAL_FLOW.maxInputBytes
  ) {
    invalidTerminalRequest()
  }
  return text
}

export function parseScrollLines(lines: unknown): number {
  if (
    typeof lines !== 'number' ||
    !Number.isInteger(lines) ||
    Math.abs(lines) > TERMINAL_FLOW.scrollback
  ) {
    invalidTerminalRequest()
  }
  return lines
}

export function parseSearchParams(raw: Record<string, unknown>): SearchParams {
  const { query, caseSensitive = false, regex = false, direction = 'current' } = raw
  if (
    typeof query !== 'string' ||
    query.length > MAX_SEARCH_QUERY ||
    /[\ud800-\udfff]/u.test(query) ||
    typeof caseSensitive !== 'boolean' ||
    typeof regex !== 'boolean' ||
    (regex && query.length > MAX_SEARCH_REGEX) ||
    (direction !== 'current' && direction !== 'next' && direction !== 'prev')
  ) {
    invalidTerminalRequest()
  }
  return { query, caseSensitive, regex, direction }
}

export function terminalSummary(
  info: Pick<TerminalInfo, 'id' | 'name' | 'shell' | 'exitCode' | 'busy'>,
  screen: Pick<Terminal, 'cols' | 'rows'>,
): TerminalTabSummary {
  return {
    terminal: info.id,
    name: redact(info.name ?? info.shell),
    exitCode: info.exitCode,
    busy: info.busy,
    cols: screen.cols,
    rows: screen.rows,
  }
}

export function localTerminalSummary(
  info: Pick<
    TerminalInfo,
    | 'id'
    | 'name'
    | 'title'
    | 'shell'
    | 'exitCode'
    | 'busy'
    | 'createdAt'
    | 'owner'
    | 'agentAllowed'
    | 'agentAsks'
    | 'control'
    | 'waiting'
    | 'localUrl'
    | 'signIn'
  >,
  screen: Pick<Terminal, 'cols' | 'rows'>,
): TerminalTabSummary {
  const opener: TerminalOpener =
    info.owner === null ? 'user' : info.owner.fromReply ? 'reply' : 'agent'
  const rawControl = info.control?.kind
  const control: TerminalControlKind =
    rawControl === 'agent' || rawControl === 'you' || rawControl === 'asks' ? rawControl : 'idle'
  const safeLocalUrl =
    typeof info.localUrl === 'string' &&
    info.localUrl.length > 0 &&
    redact(info.localUrl) === info.localUrl
      ? info.localUrl
      : null
  return {
    ...terminalSummary(info, screen),
    title: redact(info.title || info.shell),
    createdAt: info.createdAt,
    opener,
    ownerAgentId: info.owner?.agentId ?? null,
    agentAllowed: Boolean(info.agentAllowed),
    agentAsks: Boolean(info.agentAsks),
    control,
    waitingPassword: info.waiting === 'password',
    localUrl: safeLocalUrl,
    signIn: info.signIn === true,
  }
}

export function createTerminalScreen(cols: number, rows: number): Terminal {
  return new RustTerminal(cols, rows)
}

function lineReader(screen: Terminal) {
  let start = -1
  let lines: [string, boolean][] = []
  return (row: number) => {
    if (row < start || row >= start + lines.length) {
      start = Math.floor(row / 128) * 128
      lines = screen.page(start, 128, false).lines
    }
    const item = lines[row - start]
    if (!item) return undefined
    const joined = Buffer.byteLength(item[0]) > 4096 ? REDACTED : item[0]
    return { joined, displayedBytes: Buffer.byteLength(joined.trimEnd()), isWrapped: item[1] }
  }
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

// Search always runs on redacted logical lines so secrets masked by displayTerminalScreen()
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

  const totalLines = screen.buffer.active.length
  const readLine = lineReader(screen)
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
      const line = readLine(row)
      if (!line) {
        lineTruncated = true
        row = totalLines
        break
      }
      if (row > startRow && !line.isWrapped) break
      const { joined, displayedBytes } = line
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

export function runTerminalSearch(
  screen: Terminal,
  existing: TabSearch | undefined,
  params: SearchParams,
): { nextSearch: TabSearch | undefined; result: SearchSummary } {
  const { query, caseSensitive, regex, direction } = params
  if (!query) {
    return {
      nextSearch: undefined,
      result: {
        total: 0,
        current: 0,
        invalidRegex: false,
        truncated: false,
        truncatedReason: null,
      },
    }
  }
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
      screen,
      query,
      caseSensitive,
      regex,
    )
    let current = -1
    if (!invalidRegex && matches.length > 0) {
      if (sameQuery && direction !== 'current') {
        const base = preserveMatchIndex(screen, matches, anchor)
        const delta = direction === 'prev' ? -1 : 1
        current = (base + delta + matches.length) % matches.length
      } else {
        current = pickViewportMatch(screen, matches)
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
  } else {
    activeSearch = existing
    if (direction !== 'current' && !activeSearch.invalidRegex && activeSearch.matches.length > 0) {
      const count = activeSearch.matches.length
      const delta = direction === 'prev' ? -1 : 1
      activeSearch.current =
        activeSearch.current < 0 ? 0 : (activeSearch.current + delta + count) % count
    }
  }
  if (activeSearch.current >= 0) {
    scrollToMatch(screen, activeSearch.matches[activeSearch.current])
  }
  return {
    nextSearch: activeSearch,
    result: {
      total: activeSearch.matches.length,
      current: activeSearch.current >= 0 ? activeSearch.current + 1 : 0,
      invalidRegex: activeSearch.invalidRegex,
      truncated: activeSearch.truncated,
      truncatedReason: activeSearch.truncatedReason,
    },
  }
}

function readViewport(screen: Terminal) {
  const { viewportY: top, baseY: base } = screen.buffer.active
  const page = screen.page(top, screen.rows, true)
  const lines = page.lines.map(([text]) =>
    Buffer.byteLength(text) > 4096 ? REDACTED : text.trimEnd(),
  )
  return {
    lines,
    runs: page.runs,
    top,
    base,
    cursorX: page.cursorX,
    cursorY: base + page.cursorY - top,
    applicationCursor: page.applicationCursor,
    bracketedPaste: page.bracketedPaste,
    wrapped: (index: number) => page.lines[index]?.[1] ?? false,
  }
}

export function displayTerminalScreen(screen: Terminal, search?: TabSearch): TerminalScreenFrame {
  const { lines, runs, wrapped, ...frame } = readViewport(screen)
  // Mask the logical line before splitting it back into screen rows: a secret
  // can span a soft wrap, a colour change or several PTY callbacks.
  let privateKey = false
  const redactedRows = new Set<number>()
  for (let i = 0; i < lines.length;) {
    let end = i + 1
    while (end < lines.length && wrapped(end)) end++
    let prefix = ''
    if (i === 0 && wrapped(0)) {
      const { top } = frame
      const readLine = lineReader(screen)
      let start = top
      while (start > 0 && top - start < 128 && readLine(start)?.isWrapped && prefix.length < 4096) {
        prefix = (readLine(--start)?.joined.trimEnd() ?? '') + prefix
      }
      if (readLine(start)?.isWrapped) {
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
    ...frame,
    ...(search ? { search: projectSearch(screen, lines, search) } : {}),
  }
}
