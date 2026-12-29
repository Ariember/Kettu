// Local persisted plain-text composer drafts and manual prompt stash for live
// synced sessions. Stores a single dedicated JSON file inside the locked GPUI
// profile, enforces symlink/hardlink/size/mode checks and atomic serialized
// writes, gates reads/writes on `general.restoreLastSession`, blocks sensitive
// secrets, slash commands, attachments and non-eligible sessions, and never
// resurrects stale text when a newer draft or stash entry is skipped.
import { Buffer } from 'node:buffer'
import { lstat, mkdir, readFile, unlink } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { platform } from 'node:process'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { HOST_MENTION_LIMIT } from '@shared/host-mentions'
import type { SettingsFile } from '@shared/settings'
import type { SessionView } from '@shared/thread'
import { isAbsolutePath, isInside } from '../../../src/agent-host/paths'
import { writeFileAtomic } from '../../../src/host-services/json-file'
import { isValidAttachmentId, isValidThumbDataUrl } from './live-attachments'
import { validHostBinding } from './live-host-mentions'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export const DRAFTS_FILE_NAME = 'composer-drafts.json'
export const MAX_ITEM_BYTES = 32 * 1024
export const MAX_STASH_ITEMS = 50
export const MAX_SESSION_BYTES = 128 * 1024
export const MAX_DRAFT_QUOTES = 64
export const MAX_DRAFT_ATTACHMENTS = 20
const MAX_STORED_ATTACHMENT_THUMB_CHARS = 16 * 1024
const MAX_STORE_SESSIONS = 64
const MAX_STORE_FILE_BYTES = 2 * 1024 * 1024
const MAX_WIRE_STASH_INPUT = 256
const MAX_WIRE_QUOTES_INPUT = 128
const MAX_WIRE_TEXT_BYTES = 1024 * 1024
const MAX_U32 = 0xffff_ffff

const LOAD_KEYS = new Set(['action'])
const SAVE_KEYS = new Set([
  'action',
  'draft',
  'stash',
  'quotes',
  'attachments',
  'quotedStash',
  'computerBindings',
])
const CLEAR_KEYS = new Set(['action'])
const QUOTE_KEYS = new Set(['id', 'text', 'entryId', 'start', 'end', 'turnNumber'])
const ATTACHMENT_KEYS = new Set(['id', 'type', 'name', 'mimeType', 'size', 'thumb', 'animated'])
const ATTACHMENT_TYPES = new Set(['image', 'file', 'folder', 'text'])
const QUOTED_STASH_KEYS = new Set(['text', 'quotes'])

const QUOTE_ID_RE = /^[A-Za-z0-9_-]{1,64}$/

const EXTRA_SENSITIVE_RE =
  /(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|Authorization\s*:\s*Bearer\s+\S+|\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})\b)/

const SKIP_PRIORITY: Readonly<Record<DraftSkipReason, number>> = {
  disabled: 0,
  sensitive: 1,
  command: 2,
  too_large: 3,
}

export type DraftSkipReason = 'disabled' | 'sensitive' | 'command' | 'too_large'

export interface WireDraftQuote {
  id: string
  text: string
  entryId?: string
  start?: number
  end?: number
  turnNumber?: number
}

export type WireDraftAttachmentType = 'image' | 'file' | 'folder' | 'text'

export interface WireDraftAttachment {
  id: string
  type: WireDraftAttachmentType
  name: string
  mimeType?: string
  size?: number
  thumb?: string
  animated?: boolean
}

export interface WireQuotedStashItem {
  text: string
  quotes: WireDraftQuote[]
}

type ComputerBindings = Record<string, string | null>

export interface WireDraftsLoadResult {
  action: 'load'
  enabled: boolean
  draft: string | null
  stash: string[]
  quotes?: WireDraftQuote[]
  attachments?: WireDraftAttachment[]
  quotedStash?: WireQuotedStashItem[]
  computerBindings?: ComputerBindings
}

export interface WireDraftsSaveResult {
  action: 'save'
  saved: boolean
  skipped?: DraftSkipReason
}

export interface WireDraftsClearResult {
  action: 'clearDraft'
  cleared: boolean
}

export interface WireDraftsCleanupFailedEvent {
  event: 'cleanupFailed'
  error: SafeErrorCode
}

export type WireDraftsResult = WireDraftsLoadResult | WireDraftsSaveResult | WireDraftsClearResult

export interface DraftsSettings {
  snapshot(): Pick<SettingsFile, 'general'>
  onRestoreLastSessionDisable?(handler: () => Promise<void>): () => void
}

interface StoredSessionDraft {
  draft: string | null
  stash: string[]
  quotes?: WireDraftQuote[]
  attachments?: WireDraftAttachment[]
  quotedStash?: WireQuotedStashItem[]
  computerBindings?: ComputerBindings
  updatedAt: number
}

interface DraftsStoreFile {
  version: 1
  sessions: Record<string, StoredSessionDraft>
}

type ParsedRequest =
  | { action: 'load' }
  | {
      action: 'save'
      draft: string
      stash: string[]
      quotes: WireDraftQuote[]
      attachments: WireDraftAttachment[]
      quotedStash: WireQuotedStashItem[]
      computerBindings?: ComputerBindings
    }
  | { action: 'clearDraft' }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasForbiddenControl(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdfff) {
      // Allow valid UTF-16 surrogate pairs; reject lone surrogates.
      if (code <= 0xdbff && i + 1 < value.length) {
        const next = value.charCodeAt(i + 1)
        if (next >= 0xdc00 && next <= 0xdfff) {
          i += 1
          continue
        }
      }
      return true
    }
    if (code === 0x7f) return true
    if (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) return true
  }
  return false
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseRequestToken(token: number): number {
  if (typeof token !== 'number' || !Number.isSafeInteger(token) || token < 1 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function assertAllowedKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseWireQuote(raw: unknown): WireDraftQuote {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, QUOTE_KEYS)
  if (typeof raw.id !== 'string' || !QUOTE_ID_RE.test(raw.id)) {
    throw new PreviewError('invalid_request')
  }
  if (typeof raw.text !== 'string' || hasForbiddenControl(raw.text)) {
    throw new PreviewError('invalid_request')
  }
  if (Buffer.byteLength(raw.text, 'utf8') > MAX_WIRE_TEXT_BYTES) {
    throw new PreviewError('text_too_long')
  }
  const out: WireDraftQuote = { id: raw.id, text: raw.text }
  if (raw.entryId !== undefined) {
    if (
      typeof raw.entryId !== 'string' ||
      raw.entryId.length === 0 ||
      raw.entryId.length > 128 ||
      hasForbiddenControl(raw.entryId)
    ) {
      throw new PreviewError('invalid_request')
    }
    out.entryId = raw.entryId
  }
  if (raw.start !== undefined) {
    if (typeof raw.start !== 'number' || !Number.isSafeInteger(raw.start) || raw.start < 0) {
      throw new PreviewError('invalid_request')
    }
    out.start = raw.start
  }
  if (raw.end !== undefined) {
    if (typeof raw.end !== 'number' || !Number.isSafeInteger(raw.end) || raw.end < 0) {
      throw new PreviewError('invalid_request')
    }
    out.end = raw.end
  }
  if (raw.turnNumber !== undefined) {
    if (
      typeof raw.turnNumber !== 'number' ||
      !Number.isSafeInteger(raw.turnNumber) ||
      raw.turnNumber < 1
    ) {
      throw new PreviewError('invalid_request')
    }
    out.turnNumber = raw.turnNumber
  }
  return out
}

function parseWireQuotedStashItem(raw: unknown): WireQuotedStashItem {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, QUOTED_STASH_KEYS)
  if (typeof raw.text !== 'string' || hasForbiddenControl(raw.text)) {
    throw new PreviewError('invalid_request')
  }
  if (Buffer.byteLength(raw.text, 'utf8') > MAX_WIRE_TEXT_BYTES) {
    throw new PreviewError('text_too_long')
  }
  if (!Array.isArray(raw.quotes) || raw.quotes.length > MAX_WIRE_QUOTES_INPUT) {
    throw new PreviewError('invalid_request')
  }
  return {
    text: raw.text,
    quotes: raw.quotes.map(parseWireQuote),
  }
}

// The stored map is scoped to one session. Never persist the coordinates of
// deleted or rejected drafts, even if their text was present in the request.
function computerBindingsFor(
  value: unknown,
  draft: string | null,
  stash: string[],
  quoted: WireQuotedStashItem[],
  error: 'invalid_request' | 'request_failed' = 'invalid_request',
): { computerBindings?: ComputerBindings } {
  if (value === undefined) return {}
  if (!isRecord(value)) throw new PreviewError(error)
  const entries = Object.entries(value)
  if (entries.length > (MAX_STASH_ITEMS + 1) * HOST_MENTION_LIMIT) throw new PreviewError(error)
  const texts = [draft ?? '', ...stash, ...quoted.map((entry) => entry.text)]
  const computerBindings: ComputerBindings = {}
  for (const [marker, hostId] of entries) {
    if (
      !validHostBinding(marker, hostId) ||
      (hostId !== null && (typeof hostId !== 'string' || isSensitiveText(hostId)))
    ) {
      throw new PreviewError(error)
    }
    if (texts.some((text) => text.includes(marker))) computerBindings[marker] = hostId
  }
  return Object.keys(computerBindings).length ? { computerBindings } : {}
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const { action } = data
  if (typeof action !== 'string') throw new PreviewError('invalid_request')
  if (action === 'load') {
    assertAllowedKeys(data, LOAD_KEYS)
    return { action: 'load' }
  }
  if (action === 'clearDraft') {
    assertAllowedKeys(data, CLEAR_KEYS)
    return { action: 'clearDraft' }
  }
  if (action !== 'save') throw new PreviewError('unsupported_op')

  assertAllowedKeys(data, SAVE_KEYS)
  if (typeof data.draft !== 'string' || !Array.isArray(data.stash)) {
    throw new PreviewError('invalid_request')
  }
  if (data.stash.length > MAX_WIRE_STASH_INPUT) {
    throw new PreviewError('text_too_long')
  }
  if (Buffer.byteLength(data.draft, 'utf8') > MAX_WIRE_TEXT_BYTES) {
    throw new PreviewError('text_too_long')
  }
  if (hasForbiddenControl(data.draft)) {
    throw new PreviewError('invalid_request')
  }
  const stash: string[] = []
  for (const item of data.stash) {
    if (typeof item !== 'string' || hasForbiddenControl(item)) {
      throw new PreviewError('invalid_request')
    }
    if (Buffer.byteLength(item, 'utf8') > MAX_WIRE_TEXT_BYTES) {
      throw new PreviewError('text_too_long')
    }
    stash.push(item)
  }
  const quotes: WireDraftQuote[] = []
  if (data.quotes !== undefined) {
    if (!Array.isArray(data.quotes)) throw new PreviewError('invalid_request')
    if (data.quotes.length > MAX_WIRE_QUOTES_INPUT) throw new PreviewError('text_too_long')
    for (const item of data.quotes) quotes.push(parseWireQuote(item))
  }
  const attachments: WireDraftAttachment[] = []
  if (data.attachments !== undefined) {
    if (!Array.isArray(data.attachments)) throw new PreviewError('invalid_request')
    if (data.attachments.length > MAX_DRAFT_ATTACHMENTS) throw new PreviewError('text_too_long')
    for (const item of data.attachments) attachments.push(parseWireAttachment(item))
  }
  const quotedStash: WireQuotedStashItem[] = []
  if (data.quotedStash !== undefined) {
    if (!Array.isArray(data.quotedStash)) throw new PreviewError('invalid_request')
    if (data.quotedStash.length > MAX_WIRE_STASH_INPUT) throw new PreviewError('text_too_long')
    for (const item of data.quotedStash) quotedStash.push(parseWireQuotedStashItem(item))
  }
  return {
    action: 'save',
    draft: data.draft,
    stash,
    quotes,
    attachments,
    quotedStash,
    ...computerBindingsFor(data.computerBindings, data.draft, stash, quotedStash),
  }
}

function parseWireAttachment(raw: unknown): WireDraftAttachment {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, ATTACHMENT_KEYS)
  if (!isValidAttachmentId(raw.id)) throw new PreviewError('invalid_request')
  if (typeof raw.type !== 'string' || !ATTACHMENT_TYPES.has(raw.type)) {
    throw new PreviewError('invalid_request')
  }
  if (
    typeof raw.name !== 'string' ||
    raw.name.trim().length === 0 ||
    raw.name.length > 255 ||
    /[\\/]/u.test(raw.name) ||
    hasForbiddenControl(raw.name)
  ) {
    throw new PreviewError('invalid_request')
  }
  const out: WireDraftAttachment = {
    id: raw.id,
    type: raw.type as WireDraftAttachmentType,
    name: raw.name,
  }
  if (raw.mimeType !== undefined) {
    if (
      typeof raw.mimeType !== 'string' ||
      raw.mimeType.length === 0 ||
      raw.mimeType.length > 128 ||
      hasForbiddenControl(raw.mimeType)
    ) {
      throw new PreviewError('invalid_request')
    }
    out.mimeType = raw.mimeType
  }
  if (raw.size !== undefined) {
    if (typeof raw.size !== 'number' || !Number.isSafeInteger(raw.size) || raw.size < 0) {
      throw new PreviewError('invalid_request')
    }
    out.size = raw.size
  }
  if (raw.thumb !== undefined) {
    if (!isValidThumbDataUrl(raw.thumb)) throw new PreviewError('invalid_request')
    if (raw.thumb.length <= MAX_STORED_ATTACHMENT_THUMB_CHARS) {
      out.thumb = raw.thumb
    }
  }
  if (raw.animated !== undefined) {
    if (typeof raw.animated !== 'boolean') throw new PreviewError('invalid_request')
    if (raw.animated) out.animated = true
  }
  return out
}

function attachmentByteSize(item: WireDraftAttachment): number {
  return (
    Buffer.byteLength(item.id, 'utf8') +
    Buffer.byteLength(item.name, 'utf8') +
    (item.mimeType ? Buffer.byteLength(item.mimeType, 'utf8') : 0) +
    (item.thumb ? Buffer.byteLength(item.thumb, 'utf8') : 0)
  )
}

function isSensitiveText(text: string): boolean {
  return redactLogText(text) !== text || EXTRA_SENSITIVE_RE.test(text)
}

function isSlashCommandText(text: string): boolean {
  return text.trimStart().startsWith('/')
}

function pickSkipReason(
  current: DraftSkipReason | undefined,
  next: DraftSkipReason,
): DraftSkipReason {
  if (!current) return next
  return SKIP_PRIORITY[next] < SKIP_PRIORITY[current] ? next : current
}

function classifyPersistableText(text: string): 'ok' | Exclude<DraftSkipReason, 'disabled'> {
  if (isSensitiveText(text)) return 'sensitive'
  if (isSlashCommandText(text)) return 'command'
  if (Buffer.byteLength(text, 'utf8') > MAX_ITEM_BYTES) return 'too_large'
  return 'ok'
}

/** Quotes may legitimately begin with `/` (paths, commands), so only check sensitivity and size. */
function classifyPersistableQuoteText(text: string): 'ok' | 'sensitive' | 'too_large' {
  if (isSensitiveText(text)) return 'sensitive'
  if (Buffer.byteLength(text, 'utf8') > MAX_ITEM_BYTES) return 'too_large'
  return 'ok'
}

function quoteByteSize(quote: WireDraftQuote): number {
  return (
    Buffer.byteLength(quote.id, 'utf8') +
    Buffer.byteLength(quote.text, 'utf8') +
    (quote.entryId ? Buffer.byteLength(quote.entryId, 'utf8') : 0)
  )
}

function isEligibleOrigin(origin: SessionView['origin'] | undefined): boolean {
  return origin === undefined || origin === 'user' || origin === 'bot_main'
}

function resolveStorePath(profile: string): string {
  if (!profile || !isAbsolutePath(profile, platform)) {
    throw new PreviewError('operation_restricted')
  }
  const target = join(profile, DRAFTS_FILE_NAME)
  if (!isInside(target, profile, platform)) {
    throw new PreviewError('operation_restricted')
  }
  return target
}

async function assertSafeProfileDir(profile: string): Promise<void> {
  const info = await lstat(profile).catch(() => null)
  if (!info || info.isSymbolicLink() || !info.isDirectory()) {
    throw new PreviewError('request_failed')
  }
}

async function assertSafeRegularOrMissing(filePath: string, maxBytes?: number): Promise<boolean> {
  let info
  try {
    info = await lstat(filePath)
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false
    throw new PreviewError('request_failed')
  }
  if (info.isSymbolicLink() || !info.isFile() || info.nlink !== 1) {
    throw new PreviewError('request_failed')
  }
  if (maxBytes !== undefined && info.size > maxBytes) {
    throw new PreviewError('request_failed')
  }
  return true
}

function validateStoredQuote(raw: unknown): WireDraftQuote {
  let quote: WireDraftQuote
  try {
    quote = parseWireQuote(raw)
  } catch {
    throw new PreviewError('request_failed')
  }
  if (quote.text.trim().length === 0 || classifyPersistableQuoteText(quote.text) !== 'ok') {
    throw new PreviewError('request_failed')
  }
  return quote
}

function validateStoredAttachment(raw: unknown): WireDraftAttachment {
  let item: WireDraftAttachment
  try {
    item = parseWireAttachment(raw)
  } catch {
    throw new PreviewError('request_failed')
  }
  if (isSensitiveText(item.name)) {
    throw new PreviewError('request_failed')
  }
  return item
}

function validateStoredEntry(raw: unknown): StoredSessionDraft {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const { draft, stash, quotes, attachments, quotedStash, updatedAt } = raw
  if (draft !== null && typeof draft !== 'string') throw new PreviewError('request_failed')
  if (!Array.isArray(stash) || stash.length > MAX_STASH_ITEMS) {
    throw new PreviewError('request_failed')
  }
  if (typeof updatedAt !== 'number' || !Number.isSafeInteger(updatedAt) || updatedAt < 0) {
    throw new PreviewError('request_failed')
  }
  let sessionBytes = 0
  let cleanDraft: string | null = null
  if (draft !== null) {
    if (hasForbiddenControl(draft) || classifyPersistableText(draft) !== 'ok') {
      throw new PreviewError('request_failed')
    }
    sessionBytes += Buffer.byteLength(draft, 'utf8')
    cleanDraft = draft
  }
  const cleanStash: string[] = []
  for (const item of stash) {
    if (
      typeof item !== 'string' ||
      item.trim().length === 0 ||
      hasForbiddenControl(item) ||
      classifyPersistableText(item) !== 'ok'
    ) {
      throw new PreviewError('request_failed')
    }
    sessionBytes += Buffer.byteLength(item, 'utf8')
    if (sessionBytes > MAX_SESSION_BYTES) throw new PreviewError('request_failed')
    cleanStash.push(item)
  }
  const cleanQuotes: WireDraftQuote[] = []
  if (quotes !== undefined) {
    if (!Array.isArray(quotes) || quotes.length > MAX_DRAFT_QUOTES) {
      throw new PreviewError('request_failed')
    }
    const seen = new Set<string>()
    for (const rawQuote of quotes) {
      const q = validateStoredQuote(rawQuote)
      if (seen.has(q.id)) throw new PreviewError('request_failed')
      seen.add(q.id)
      sessionBytes += quoteByteSize(q)
      if (sessionBytes > MAX_SESSION_BYTES) throw new PreviewError('request_failed')
      cleanQuotes.push(q)
    }
  }
  const cleanAttachments: WireDraftAttachment[] = []
  if (attachments !== undefined) {
    if (!Array.isArray(attachments) || attachments.length > MAX_DRAFT_ATTACHMENTS) {
      throw new PreviewError('request_failed')
    }
    const seen = new Set<string>()
    for (const rawAtt of attachments) {
      const item = validateStoredAttachment(rawAtt)
      if (seen.has(item.id)) throw new PreviewError('request_failed')
      seen.add(item.id)
      sessionBytes += attachmentByteSize(item)
      if (sessionBytes > MAX_SESSION_BYTES) throw new PreviewError('request_failed')
      cleanAttachments.push(item)
    }
  }
  const cleanQuotedStash: WireQuotedStashItem[] = []
  if (quotedStash !== undefined) {
    if (!Array.isArray(quotedStash) || cleanStash.length + quotedStash.length > MAX_STASH_ITEMS) {
      throw new PreviewError('request_failed')
    }
    for (const rawItem of quotedStash) {
      let parsed: WireQuotedStashItem
      try {
        parsed = parseWireQuotedStashItem(rawItem)
      } catch {
        throw new PreviewError('request_failed')
      }
      if (parsed.quotes.length === 0 || parsed.quotes.length > MAX_DRAFT_QUOTES) {
        throw new PreviewError('request_failed')
      }
      if (parsed.text.trim().length > 0 && classifyPersistableText(parsed.text) !== 'ok') {
        throw new PreviewError('request_failed')
      }
      sessionBytes += Buffer.byteLength(parsed.text, 'utf8')
      const seen = new Set<string>()
      const validatedQuotes: WireDraftQuote[] = []
      for (const rawQuote of parsed.quotes) {
        const q = validateStoredQuote(rawQuote)
        if (seen.has(q.id)) throw new PreviewError('request_failed')
        seen.add(q.id)
        sessionBytes += quoteByteSize(q)
        if (sessionBytes > MAX_SESSION_BYTES) throw new PreviewError('request_failed')
        validatedQuotes.push(q)
      }
      cleanQuotedStash.push({ text: parsed.text, quotes: validatedQuotes })
    }
  }
  return {
    draft: cleanDraft,
    stash: cleanStash,
    ...(cleanQuotes.length > 0 ? { quotes: cleanQuotes } : {}),
    ...(cleanAttachments.length > 0 ? { attachments: cleanAttachments } : {}),
    ...(cleanQuotedStash.length > 0 ? { quotedStash: cleanQuotedStash } : {}),
    ...computerBindingsFor(
      raw.computerBindings,
      cleanDraft,
      cleanStash,
      cleanQuotedStash,
      'request_failed',
    ),
    updatedAt,
  }
}

function parseStoreFile(raw: unknown): DraftsStoreFile {
  if (!isRecord(raw) || raw.version !== 1 || !isRecord(raw.sessions)) {
    throw new PreviewError('request_failed')
  }
  const sessions: Record<string, StoredSessionDraft> = Object.create(null)
  const entries = Object.entries(raw.sessions)
  if (entries.length > MAX_STORE_SESSIONS) throw new PreviewError('request_failed')
  for (const [sessionId, value] of entries) {
    if (
      !sessionId ||
      sessionId.length > 512 ||
      hasForbiddenControl(sessionId) ||
      sessionId === '__proto__' ||
      sessionId === 'constructor' ||
      sessionId === 'prototype'
    ) {
      throw new PreviewError('request_failed')
    }
    sessions[sessionId] = validateStoredEntry(value)
  }
  return { version: 1, sessions }
}

function pruneStore(store: DraftsStoreFile, keepSessionId?: string): void {
  const keys = Object.keys(store.sessions)
  if (keys.length <= MAX_STORE_SESSIONS) return
  const removable = keys
    .filter((key) => key !== keepSessionId)
    .sort((a, b) => store.sessions[a]!.updatedAt - store.sessions[b]!.updatedAt)
  let excess = keys.length - MAX_STORE_SESSIONS
  for (const key of removable) {
    if (excess <= 0) break
    delete store.sessions[key]
    excess -= 1
  }
}

async function readStore(profile: string): Promise<DraftsStoreFile> {
  const filePath = resolveStorePath(profile)
  await assertSafeProfileDir(profile)
  const exists = await assertSafeRegularOrMissing(filePath, MAX_STORE_FILE_BYTES)
  if (!exists) {
    return { version: 1, sessions: Object.create(null) }
  }
  let text: string
  try {
    text = await readFile(filePath, 'utf8')
  } catch {
    throw new PreviewError('request_failed')
  }
  if (Buffer.byteLength(text, 'utf8') > MAX_STORE_FILE_BYTES) {
    throw new PreviewError('request_failed')
  }
  let parsed: unknown
  try {
    parsed = JSON.parse(text) as unknown
  } catch {
    throw new PreviewError('request_failed')
  }
  return parseStoreFile(parsed)
}

async function writeOrRemoveStore(profile: string, store: DraftsStoreFile): Promise<void> {
  const filePath = resolveStorePath(profile)
  await assertSafeProfileDir(profile)
  const tmpPath = `${filePath}.tmp`
  await assertSafeRegularOrMissing(filePath)
  await assertSafeRegularOrMissing(tmpPath)

  const sessionKeys = Object.keys(store.sessions)
  if (sessionKeys.length === 0) {
    try {
      await unlink(filePath)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
        throw new PreviewError('request_failed')
      }
    }
    return
  }

  const serialized = `${JSON.stringify({ version: 1, sessions: store.sessions }, null, 2)}\n`
  if (Buffer.byteLength(serialized, 'utf8') > MAX_STORE_FILE_BYTES) {
    throw new PreviewError('text_too_long')
  }
  try {
    await mkdir(dirname(filePath), { recursive: true, mode: 0o700 })
    await writeFileAtomic(filePath, serialized, 0o600)
  } catch {
    throw new PreviewError('request_failed')
  }
}

/**
 * Safely deletes the dedicated GPUI drafts store file (and any stale `.tmp`) inside
 * `profile` after verifying directory and regular-file ownership. Never touches any
 * other file in the profile.
 */
export async function purgeDraftsStore(profile: string): Promise<void> {
  const filePath = resolveStorePath(profile)
  await assertSafeProfileDir(profile)
  for (const candidate of [filePath, `${filePath}.tmp`]) {
    const exists = await assertSafeRegularOrMissing(candidate)
    if (!exists) continue
    try {
      await unlink(candidate)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
        throw new PreviewError('request_failed')
      }
    }
  }
}

export class DraftsService {
  private queue: Promise<void> = Promise.resolve()
  private closed = false
  private purgePending = false
  private readonly failedSessionPurges = new Set<string>()
  private readonly trackedRows = new Map<string, number>()
  private readonly unsubRestore?: () => void

  constructor(
    private readonly context: ServiceContext,
    private readonly settings: DraftsSettings,
    options?: { registerDisableHandler?: boolean },
  ) {
    if (options?.registerDisableHandler !== false) {
      this.unsubRestore = settings.onRestoreLastSessionDisable?.(() => this.purgeForDisable())
    }
  }

  private restoreEnabled(): boolean {
    return this.settings.snapshot().general.restoreLastSession === true
  }

  private serialize<T>(work: () => Promise<T>): Promise<T> {
    const run = this.queue.then(work, work)
    this.queue = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  private resolveEligibleSession(rowId: number, expectedSessionId?: string): string {
    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    if (expectedSessionId !== undefined && sessionId !== expectedSessionId) {
      throw new PreviewError('conflict')
    }
    const summary = this.context.sessionDirectory.get(sessionId)
    if (!summary) throw new PreviewError('session_not_started')
    if (summary.archivedAt != null) throw new PreviewError('session_closed')
    if (summary.child) throw new PreviewError('operation_restricted')
    if (!isAgentId(summary.agentId) || harnessOf(summary.agentId) === 'fake-agent') {
      throw new PreviewError('operation_restricted')
    }
    if (typeof this.context.recoverySession !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const view = this.context.recoverySession(rowId)
    if (!view) throw new PreviewError('session_not_started')
    if (view.id !== sessionId || view.agentId !== summary.agentId) {
      throw new PreviewError('conflict')
    }
    if (view.parentId != null || !isEligibleOrigin(view.origin)) {
      throw new PreviewError('operation_restricted')
    }
    return sessionId
  }

  private assertStable(rowId: number, sessionId: string): void {
    if (this.closed) throw new PreviewError('request_failed')
    this.resolveEligibleSession(rowId, sessionId)
  }

  async handle(id: number, token: number, data: unknown): Promise<WireDraftsResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    const request = parseRequest(data)
    const profile = this.context.profile
    resolveStorePath(profile)

    const sessionId = this.resolveEligibleSession(rowId)

    return this.serialize(async () => {
      this.assertStable(rowId, sessionId)

      if (!this.restoreEnabled()) {
        switch (request.action) {
          case 'load':
            return { action: 'load', enabled: false, draft: null, stash: [] }
          case 'save':
            return { action: 'save', saved: false, skipped: 'disabled' }
          case 'clearDraft':
            return { action: 'clearDraft', cleared: false }
        }
      }

      if (this.purgePending) {
        await purgeDraftsStore(profile)
        this.purgePending = false
        this.failedSessionPurges.clear()
      }
      if (this.failedSessionPurges.has(sessionId)) {
        throw new PreviewError('request_failed')
      }
      this.trackedRows.set(sessionId, rowId)

      if (request.action === 'load') {
        const store = await readStore(profile)
        this.assertStable(rowId, sessionId)
        if (!this.restoreEnabled()) {
          return { action: 'load', enabled: false, draft: null, stash: [] }
        }
        const entry = store.sessions[sessionId]
        const quotes = entry?.quotes ? entry.quotes.map((q) => ({ ...q })) : []
        const attachments = entry?.attachments ? entry.attachments.map((a) => ({ ...a })) : []
        const quotedStash = entry?.quotedStash
          ? entry.quotedStash.map((item) => ({
              text: item.text,
              quotes: item.quotes.map((q) => ({ ...q })),
            }))
          : []
        return {
          action: 'load',
          enabled: true,
          draft: entry?.draft ?? null,
          stash: entry ? [...entry.stash] : [],
          ...(quotes.length > 0 ? { quotes } : {}),
          ...(attachments.length > 0 ? { attachments } : {}),
          ...(quotedStash.length > 0 ? { quotedStash } : {}),
          ...(entry?.computerBindings && { computerBindings: { ...entry.computerBindings } }),
        }
      }

      if (request.action === 'clearDraft') {
        const store = await readStore(profile)
        this.assertStable(rowId, sessionId)
        if (!this.restoreEnabled()) {
          return { action: 'clearDraft', cleared: false }
        }
        const existing = store.sessions[sessionId]
        const hasActiveDraft =
          existing !== undefined &&
          (existing.draft !== null ||
            (existing.quotes?.length ?? 0) > 0 ||
            (existing.attachments?.length ?? 0) > 0)
        if (!existing || !hasActiveDraft) {
          return { action: 'clearDraft', cleared: false }
        }
        const keptQuotedStash = existing.quotedStash ?? []
        if (existing.stash.length === 0 && keptQuotedStash.length === 0) {
          delete store.sessions[sessionId]
        } else {
          store.sessions[sessionId] = {
            draft: null,
            stash: existing.stash,
            ...(keptQuotedStash.length > 0 ? { quotedStash: keptQuotedStash } : {}),
            ...computerBindingsFor(
              existing.computerBindings,
              null,
              existing.stash,
              keptQuotedStash,
            ),
            updatedAt: Date.now(),
          }
        }
        await writeOrRemoveStore(profile, store)
        this.assertStable(rowId, sessionId)
        return { action: 'clearDraft', cleared: true }
      }

      // action === 'save'
      let skipped: DraftSkipReason | undefined
      let sessionBytes = 0
      let nextDraft: string | null = null

      if (request.draft.trim().length > 0) {
        const verdict = classifyPersistableText(request.draft)
        if (verdict === 'ok') {
          nextDraft = request.draft
          sessionBytes += Buffer.byteLength(request.draft, 'utf8')
        } else {
          skipped = pickSkipReason(skipped, verdict)
        }
      }

      const nextQuotes: WireDraftQuote[] = []
      const seenQuoteIds = new Set<string>()
      for (const quote of request.quotes) {
        if (quote.text.trim().length === 0 || seenQuoteIds.has(quote.id)) continue
        if (nextQuotes.length >= MAX_DRAFT_QUOTES) {
          skipped = pickSkipReason(skipped, 'too_large')
          break
        }
        const verdict = classifyPersistableQuoteText(quote.text)
        if (verdict !== 'ok') {
          skipped = pickSkipReason(skipped, verdict)
          continue
        }
        const bytes = quoteByteSize(quote)
        if (sessionBytes + bytes > MAX_SESSION_BYTES) {
          skipped = pickSkipReason(skipped, 'too_large')
          continue
        }
        seenQuoteIds.add(quote.id)
        nextQuotes.push(quote)
        sessionBytes += bytes
      }

      const nextAttachments: WireDraftAttachment[] = []
      const seenAttachmentIds = new Set<string>()
      for (const item of request.attachments) {
        if (seenAttachmentIds.has(item.id)) continue
        if (nextAttachments.length >= MAX_DRAFT_ATTACHMENTS) {
          skipped = pickSkipReason(skipped, 'too_large')
          break
        }
        if (isSensitiveText(item.name)) {
          skipped = pickSkipReason(skipped, 'sensitive')
          continue
        }
        let candidate = item
        let bytes = attachmentByteSize(candidate)
        if (candidate.thumb && sessionBytes + bytes > MAX_SESSION_BYTES) {
          const { thumb: _omitted, ...withoutThumb } = candidate
          void _omitted
          candidate = withoutThumb
          bytes = attachmentByteSize(candidate)
        }
        if (sessionBytes + bytes > MAX_SESSION_BYTES) {
          skipped = pickSkipReason(skipped, 'too_large')
          continue
        }
        seenAttachmentIds.add(candidate.id)
        nextAttachments.push(candidate)
        sessionBytes += bytes
      }

      const nextStash: string[] = []
      for (const item of request.stash) {
        if (item.trim().length === 0) continue
        if (nextStash.length >= MAX_STASH_ITEMS) {
          skipped = pickSkipReason(skipped, 'too_large')
          break
        }
        const verdict = classifyPersistableText(item)
        if (verdict !== 'ok') {
          skipped = pickSkipReason(skipped, verdict)
          continue
        }
        const itemBytes = Buffer.byteLength(item, 'utf8')
        if (sessionBytes + itemBytes > MAX_SESSION_BYTES) {
          skipped = pickSkipReason(skipped, 'too_large')
          continue
        }
        nextStash.push(item)
        sessionBytes += itemBytes
      }

      const nextQuotedStash: WireQuotedStashItem[] = []
      for (const entry of request.quotedStash) {
        if (entry.quotes.length === 0) continue
        if (nextStash.length + nextQuotedStash.length >= MAX_STASH_ITEMS) {
          skipped = pickSkipReason(skipped, 'too_large')
          break
        }
        let entrySkip: DraftSkipReason | undefined
        if (entry.text.trim().length > 0) {
          const textVerdict = classifyPersistableText(entry.text)
          if (textVerdict !== 'ok') entrySkip = pickSkipReason(entrySkip, textVerdict)
        }
        const cleanEntryQuotes: WireDraftQuote[] = []
        const entrySeen = new Set<string>()
        let entryBytes = Buffer.byteLength(entry.text, 'utf8')
        for (const q of entry.quotes) {
          if (q.text.trim().length === 0 || entrySeen.has(q.id)) continue
          if (cleanEntryQuotes.length >= MAX_DRAFT_QUOTES) {
            entrySkip = pickSkipReason(entrySkip, 'too_large')
            break
          }
          const qVerdict = classifyPersistableQuoteText(q.text)
          if (qVerdict !== 'ok') {
            entrySkip = pickSkipReason(entrySkip, qVerdict)
            continue
          }
          entrySeen.add(q.id)
          cleanEntryQuotes.push(q)
          entryBytes += quoteByteSize(q)
        }
        if (entrySkip !== undefined) {
          skipped = pickSkipReason(skipped, entrySkip)
          continue
        }
        if (cleanEntryQuotes.length === 0) continue
        if (sessionBytes + entryBytes > MAX_SESSION_BYTES) {
          skipped = pickSkipReason(skipped, 'too_large')
          continue
        }
        nextQuotedStash.push({ text: entry.text, quotes: cleanEntryQuotes })
        sessionBytes += entryBytes
      }

      const store = await readStore(profile)
      this.assertStable(rowId, sessionId)
      if (!this.restoreEnabled()) {
        return { action: 'save', saved: false, skipped: 'disabled' }
      }

      if (
        nextDraft === null &&
        nextQuotes.length === 0 &&
        nextAttachments.length === 0 &&
        nextStash.length === 0 &&
        nextQuotedStash.length === 0
      ) {
        delete store.sessions[sessionId]
      } else {
        store.sessions[sessionId] = {
          draft: nextDraft,
          stash: nextStash,
          ...(nextQuotes.length > 0 ? { quotes: nextQuotes } : {}),
          ...(nextAttachments.length > 0 ? { attachments: nextAttachments } : {}),
          ...(nextQuotedStash.length > 0 ? { quotedStash: nextQuotedStash } : {}),
          ...computerBindingsFor(request.computerBindings, nextDraft, nextStash, nextQuotedStash),
          updatedAt: Date.now(),
        }
        pruneStore(store, sessionId)
      }

      await writeOrRemoveStore(profile, store)
      this.assertStable(rowId, sessionId)

      return skipped === undefined
        ? { action: 'save', saved: true }
        : { action: 'save', saved: false, skipped }
    })
  }

  /**
   * Serializes store removal after `restoreLastSession` commits to `false`, and
   * again before a persisted `false -> true` re-enable (so an earlier failed
   * purge across a process restart can never resurrect stale drafts).
   */
  async purgeForDisable(): Promise<void> {
    const profile = this.context.profile
    this.purgePending = true
    return this.serialize(async () => {
      await purgeDraftsStore(profile)
      this.purgePending = false
      this.failedSessionPurges.clear()
      this.trackedRows.clear()
    })
  }

  private async purgeSession(sessionId: string): Promise<void> {
    const profile = this.context.profile
    const rowId = this.trackedRows.get(sessionId) ?? 0
    return this.serialize(async () => {
      if (this.closed) return
      try {
        if (!this.restoreEnabled()) {
          this.trackedRows.delete(sessionId)
          return
        }
        const store = await readStore(profile)
        if (!Object.hasOwn(store.sessions, sessionId)) {
          this.failedSessionPurges.delete(sessionId)
          this.trackedRows.delete(sessionId)
          return
        }
        delete store.sessions[sessionId]
        await writeOrRemoveStore(profile, store)
        this.failedSessionPurges.delete(sessionId)
        this.trackedRows.delete(sessionId)
      } catch (error) {
        this.failedSessionPurges.add(sessionId)
        if (!this.closed) {
          this.context.emit(rowId, {
            event: 'cleanupFailed',
            error: toSafeErrorCode(error, 'cleanup_failed'),
          } satisfies WireDraftsCleanupFailedEvent)
        }
      }
    })
  }

  receive(event: HostEvent): void {
    if (this.closed || !isRecord(event)) return
    if (event.type === 'session.removed' && typeof event.sessionId === 'string') {
      void this.purgeSession(event.sessionId)
      return
    }
    if (
      event.type === 'session.summary' &&
      isRecord(event.summary) &&
      typeof event.summary.id === 'string' &&
      event.summary.archivedAt != null
    ) {
      void this.purgeSession(event.summary.id)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.unsubRestore?.()
    await this.queue
  }
}
