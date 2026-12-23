// Session-scoped thread insights service for GPUI `--live` mode (service channel: `insights`).
// Covers upstream `sessions.pageWindow`, `sessions.entry`, `sessions.modelRequestsOverview`,
// `sessions.outputs`, `sessions.outline` / `sessions.outlineTitles`, `sessions.translateThought`,
// `sessions.usages`, `sessions.contextEstimates`, and `sessions.sendOriginal` with strict row/handle
// binding, secret redaction, bounded wire payloads, and live invalidation events.
import {
  THOUGHT_TRANSLATE_MAX_CHARS,
  type HostEvent,
  type OutlineEntry,
  type OutlineTitle,
  type SessionOutputs,
  type SessionUsageItem,
} from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import type { ContextDefinitionEstimate, ContextEstimates } from '@shared/context'
import { redactLogText } from '@shared/log/process-log'
import type {
  ModelRequestsOverview,
  RequestTokens,
  RequestsSystem,
  RequestsSource,
} from '@shared/model-requests'
import { PortRequestError } from '@shared/port-rpc'
import { splitPrompt } from '@shared/prompt-blocks'
import {
  hasToolDigest,
  isToolContentDigest,
  toolContentItems,
  type AnyToolContent,
  type ContentRef,
  type DigestedThreadEntry,
  type PageWindow,
  type PlanItem,
  type SessionUsage,
  type ThreadEntry,
  type UserContent,
} from '@shared/thread'
import { isPluginRewritten, type PluginRewritten } from '@shared/thread-plugins'
import type { ServiceContext } from './live-services'
import {
  messageAnchor,
  parseEntryId,
  parseU32,
  PreviewError,
  toSafeErrorCode,
  type SafeErrorCode,
} from './protocol'

const MAX_U32 = 0xffff_ffff
const MAX_HANDLE_CHARS = 64
const MAX_ENTRY_ID_CHARS = 200
const MAX_LANGUAGE_CHARS = 35
const LANGUAGE_TAG_RE = /^[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*$/
const ANCHOR_RE = /^[0-9a-f]{64}$/
const LEGACY_WINDOW_LOOKAHEAD = 200

const MAX_WINDOW_ENTRIES = 250
const MAX_OUTLINE_ENTRIES = 1_000
const MAX_USAGES_HANDLES = 100
const MAX_OUTPUTS_CACHE = 80
const MAX_THOUGHT_CACHE = 200
const MAX_ANCHOR_SESSIONS = 64
const MAX_ANCHORS_PER_SESSION = 2_000
const MAX_ARTIFACTS = 64
const MAX_REFERENCES = 64
const MAX_PLAN_ITEMS = 100
const MAX_ESTIMATE_ITEMS = 200
const MAX_SYSTEM_BLOCKS = 40
const MAX_TOOL_GROUPS = 64
const MAX_TOOLS_PER_GROUP = 128
const MAX_TOOL_CHANGES = 32
const MAX_CONTENT_ITEMS = 40
const MAX_LOCATIONS = 40

const MAX_LINE_CHARS = 240
const MAX_TITLE_CHARS = 180
const MAX_BODY_CHARS = 1_200
const MAX_REPLY_CHARS = 2_000
const MAX_ENTRY_TEXT_CHARS = 24_000
const MAX_RAW_INPUT_CHARS = 8_000
const MAX_DIFF_SIDE_CHARS = 8_000
const MAX_TRANSLATION_CHARS = 32_000
const MAX_REWRITTEN_CHARS = 12_000
const MAX_URL_CHARS = 512

const VALID_SOURCES = new Set<RequestsSource>([
  'claude',
  'codex',
  'opencode',
  'cline',
  'antigravity',
  'pi',
  'acp',
])

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  unknown_method: 'unsupported_op',
  not_found: 'not_found',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  busy: 'session_busy',
  invalid_params: 'invalid_request',
  auth_required: 'auth_required',
  agent_unavailable: 'agent_unavailable',
  conflict: 'conflict',
}

export interface WirePluginAuthor {
  pluginId: string
  plugin: string
}

export interface WireRewritten {
  by: WirePluginAuthor[]
  original: string
  sentText: string
}

export type WireInsightEntryKind =
  'user' | 'agent' | 'thought' | 'tool' | 'plan' | 'notice' | 'other'

export interface WireInsightEntry {
  entryId: string
  anchor: string
  kind: WireInsightEntryKind
  text: string
  title?: string
  toolKind?: string
  status?: string
  hasDigest: boolean
  translatable: boolean
  streaming?: boolean
  durationMs?: number
  at?: number
  rewritten?: WireRewritten
}

export interface WirePageWindowResult {
  action: 'pageWindow'
  handle: string
  entries: WireInsightEntry[]
  older: number | null
  newer: number | null
  truncated: boolean
}

export interface WireFullContentItem {
  kind: 'markdown' | 'diff' | 'text' | 'digest'
  text?: string
  path?: string
  oldText?: string
  newText?: string
  added?: number | null
  removed?: number | null
  size?: number
  lines?: number
  truncated: boolean
}

export interface WireFullEntry {
  entryId: string
  anchor: string
  kind: WireInsightEntryKind
  text: string
  title?: string
  toolKind?: string
  status?: string
  description?: string
  rawInput?: string
  hasDigest: boolean
  translatable: boolean
  durationMs?: number
  at?: number
  rewritten?: WireRewritten
  contentItems: WireFullContentItem[]
  locations: { path: string; line?: number }[]
  truncated: boolean
}

export interface WireEntryResult {
  action: 'entry'
  handle: string
  entry: WireFullEntry
}

export interface WireRequestTokens {
  input: number | null
  cacheRead: number | null
  cacheWrite: number | null
  cacheWrite1h: number | null
  output: number | null
  reasoning: number | null
}

export interface WireRequestsSystem {
  kind: 'system' | 'instructions'
  blocks: { preview: string; chars: number }[]
  groups: { kind: 'builtin' | 'mcp' | 'other'; name: string; tools: string[] }[]
  toolCount: number | null
  changes: { at: number | null; added: string[]; removed: string[] }[]
}

export interface WireModelRequestsOverview {
  source: RequestsSource
  requests: number | null
  costUsd: number | null
  tokens: WireRequestTokens | null
  system: WireRequestsSystem | null
  turnCount: number | null
}

export interface WireModelRequestsOverviewResult {
  action: 'modelRequestsOverview'
  handle: string
  available: boolean
  overview: WireModelRequestsOverview | null
}

export interface WirePlanItem {
  content: string
  priority: 'high' | 'medium' | 'low'
  status: 'pending' | 'in_progress' | 'completed'
}

export interface WireSessionOutputs {
  artifacts: { id: string; title: string }[]
  references: string[]
  reply: string | null
  turnMs: number | null
  plan: WirePlanItem[] | null
  turnStartedAt: number | null
}

export interface WireOutputsResult {
  action: 'outputs'
  handle: string
  outputs: WireSessionOutputs
}

export interface WireOutlineEntry {
  pos: number
  entryId: string
  anchor: string
  text: string
  title: string | null
  body?: string
  at?: number
}

export interface WireOutlineResult {
  action: 'outline'
  handle: string
  entries: WireOutlineEntry[]
  truncated: boolean
}

export interface WireOutlineTitle {
  pos: number
  title: string
  anchor?: string
}

export interface WireOutlineTitlesResult {
  action: 'outlineTitles'
  handle: string
  titles: WireOutlineTitle[]
}

export interface WireTranslateThoughtResult {
  action: 'translateThought'
  handle: string
  entryId: string
  anchor: string
  language: string
  translation: string
  agent: string
  model: string | null
  fallbackFrom: string | null
  cached: boolean
}

export interface WireSessionUsage {
  used: number
  size: number
  autoCompactWindow?: number
  pending?: boolean
  cost: {
    amount: number
    currency: string
    source: 'reported' | 'estimated'
    partial?: boolean
  } | null
  tokens: {
    total: number
    input: number
    output: number
    thought: number | null
    cacheRead: number | null
    cacheWrite: number | null
  } | null
}

export interface WireSessionUsageItem {
  handle: string
  usage: WireSessionUsage | null
}

export interface WireFamilyUsageRollup {
  memberCount: number
  tokensKnown: number
  tokensMissing: number
  tokensPartial: boolean
  totalTokens: number | null
  inputTokens: number | null
  outputTokens: number | null
  cacheReadTokens: number | null
  cacheWriteTokens: number | null
  costKnown: number
  costMissing: number
  costPartial: boolean
  costs: { currency: string; amount: number; estimated: boolean }[]
}

export interface WireUsagesResult {
  action: 'usages'
  items: WireSessionUsageItem[]
  rollup: WireFamilyUsageRollup
}

export interface WireContextDefinitionEstimate {
  name: string
  tokens: number | null
}

export interface WireContextEstimates {
  skills: WireContextDefinitionEstimate[] | null
  mcpServers: WireContextDefinitionEstimate[] | null
}

export interface WireContextEstimatesResult {
  action: 'contextEstimates'
  handle: string
  estimates: WireContextEstimates | null
}

export interface WireSendOriginalResult {
  action: 'sendOriginal'
  handle: string
  entryId: string
  anchor: string
  sent: boolean
}

export type WireInsightsResult =
  | WirePageWindowResult
  | WireEntryResult
  | WireModelRequestsOverviewResult
  | WireOutputsResult
  | WireOutlineResult
  | WireOutlineTitlesResult
  | WireTranslateThoughtResult
  | WireUsagesResult
  | WireContextEstimatesResult
  | WireSendOriginalResult

type InsightsRequest =
  | {
      action: 'pageWindow'
      handle?: string
      before?: number
      from?: number
      entryId?: string
      anchor?: string
      alignTurn?: boolean
      latest?: boolean
    }
  | {
      action: 'entry'
      handle?: string
      entryId?: string
      anchor?: string
    }
  | { action: 'modelRequestsOverview'; handle?: string }
  | { action: 'outputs'; handle?: string }
  | { action: 'outline'; handle?: string }
  | { action: 'outlineTitles'; handle?: string }
  | {
      action: 'translateThought'
      handle?: string
      entryId?: string
      anchor?: string
      text?: string
      language?: string
      auto?: boolean
    }
  | { action: 'usages'; handles?: string[] }
  | { action: 'contextEstimates'; handle?: string }
  | {
      action: 'sendOriginal'
      handle?: string
      entryId?: string
      anchor?: string
    }

interface ResolvedSession {
  id: string
  handle: string
  archived: boolean
}

interface CachedThought {
  translation: string
  agent: string
  model: string | null
  fallbackFrom: string | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function isPreviewErrorLike(error: unknown): error is { code: SafeErrorCode } {
  if (error instanceof PreviewError) return true
  if (error instanceof Error && error.name === 'PreviewError' && 'code' in error) {
    const code = (error as Error & { code?: unknown }).code
    return typeof code === 'string'
  }
  return false
}

function portErrorCode(error: unknown): string | undefined {
  if (error instanceof PortRequestError) return error.code
  if (error instanceof Error && error.name === 'PortRequestError' && 'code' in error) {
    const code = (error as Error & { code?: unknown }).code
    if (typeof code === 'string') return code
  }
  return undefined
}

function mapHostError(error: unknown): PreviewError {
  if (isPreviewErrorLike(error)) return new PreviewError(error.code)
  const code = portErrorCode(error)
  if (code && Object.hasOwn(HOST_ERROR_CODES, code)) {
    return new PreviewError(HOST_ERROR_CODES[code]!)
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function isFakeAgent(agentId: unknown): boolean {
  if (typeof agentId !== 'string') return false
  if (agentId === 'fake' || agentId.startsWith('fake~')) return true
  return isAgentId(agentId) && harnessOf(agentId) === 'fake-agent'
}

function assertAllowedKeys(raw: Record<string, unknown>, allowed: readonly string[]): void {
  for (const key of Object.keys(raw)) {
    if (key !== 'action' && !allowed.includes(key)) {
      throw new PreviewError('unexpected_field')
    }
  }
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseToken(token: number): number {
  const parsed = parseU32(token)
  if (parsed === undefined || parsed === 0) throw new PreviewError('invalid_token')
  return parsed
}

function parseOptionalHandle(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_HANDLE_CHARS ||
    /[\p{Cc}\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalEntryId(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_ENTRY_ID_CHARS) {
    throw new PreviewError('invalid_entry')
  }
  const parsed = parseEntryId(value)
  if (!parsed || /[\ud800-\udfff]/u.test(parsed)) {
    throw new PreviewError('invalid_entry')
  }
  return parsed
}

function parseOptionalAnchor(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string' || !ANCHOR_RE.test(value)) {
    throw new PreviewError('invalid_entry')
  }
  return value
}

function parseNonNegInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalLanguage(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_LANGUAGE_CHARS ||
    !LANGUAGE_TAG_RE.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function clampString(raw: string, maxChars: number): { text: string; truncated: boolean } {
  if (raw.length <= maxChars) return { text: raw, truncated: false }
  const slice = raw.slice(0, Math.max(0, maxChars - 1)).replace(/[\ud800-\udbff]$/, '')
  return { text: `${slice}…`, truncated: true }
}

function safeLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = redactLogText(value)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/[\s\p{Cc}\u202a-\u202e\u2066-\u2069]+/gu, ' ')
    .trim()
  if (!cleaned) return ''
  return clampString(cleaned, maxChars).text
}

function safeBlock(value: unknown, maxChars: number): { text: string; truncated: boolean } {
  if (typeof value !== 'string') return { text: '', truncated: false }
  const cleaned = redactLogText(value)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/\r\n?/g, '\n')
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ''))
  return clampString(cleaned, maxChars)
}

function safeNonNegNumber(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) return null
  return value
}

function safeNonNegInt(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) return null
  return value
}

function parseRequest(data: unknown): InsightsRequest {
  if (!isRecord(data) || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'pageWindow': {
      assertAllowedKeys(data, [
        'handle',
        'before',
        'from',
        'entryId',
        'anchor',
        'alignTurn',
        'latest',
      ])
      const handle = parseOptionalHandle(data.handle)
      const latest = data.latest === undefined ? undefined : data.latest
      if (latest !== undefined && typeof latest !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const alignTurn = data.alignTurn === undefined ? undefined : data.alignTurn
      if (alignTurn !== undefined && typeof alignTurn !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const entryId = parseOptionalEntryId(data.entryId)
      const anchor = parseOptionalAnchor(data.anchor)
      const from = data.from === undefined ? undefined : parseNonNegInt(data.from)
      const before = data.before === undefined ? undefined : parseNonNegInt(data.before)
      if (before === undefined) {
        if (latest !== true) throw new PreviewError('invalid_request')
        if (from !== undefined || entryId !== undefined || anchor !== undefined) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'pageWindow',
          ...(handle !== undefined ? { handle } : {}),
          latest: true,
        }
      }
      if (from === undefined && entryId === undefined && anchor === undefined) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'pageWindow',
        ...(handle !== undefined ? { handle } : {}),
        before,
        ...(from !== undefined ? { from } : {}),
        ...(entryId !== undefined ? { entryId } : {}),
        ...(anchor !== undefined ? { anchor } : {}),
        ...(alignTurn !== undefined ? { alignTurn } : {}),
      }
    }
    case 'entry': {
      assertAllowedKeys(data, ['handle', 'entryId', 'anchor'])
      const handle = parseOptionalHandle(data.handle)
      const entryId = parseOptionalEntryId(data.entryId)
      const anchor = parseOptionalAnchor(data.anchor)
      if (entryId === undefined && anchor === undefined) {
        throw new PreviewError('invalid_entry')
      }
      return {
        action: 'entry',
        ...(handle !== undefined ? { handle } : {}),
        ...(entryId !== undefined ? { entryId } : {}),
        ...(anchor !== undefined ? { anchor } : {}),
      }
    }
    case 'modelRequestsOverview':
    case 'outputs':
    case 'outline':
    case 'outlineTitles':
    case 'contextEstimates': {
      assertAllowedKeys(data, ['handle'])
      const handle = parseOptionalHandle(data.handle)
      return {
        action: data.action,
        ...(handle !== undefined ? { handle } : {}),
      }
    }
    case 'translateThought': {
      assertAllowedKeys(data, ['handle', 'entryId', 'anchor', 'text', 'language', 'auto'])
      const handle = parseOptionalHandle(data.handle)
      const entryId = parseOptionalEntryId(data.entryId)
      const anchor = parseOptionalAnchor(data.anchor)
      if (entryId === undefined && anchor === undefined) {
        throw new PreviewError('invalid_entry')
      }
      let text: string | undefined
      if (data.text !== undefined) {
        if (typeof data.text !== 'string') throw new PreviewError('invalid_request')
        if (data.text.length > THOUGHT_TRANSLATE_MAX_CHARS) {
          throw new PreviewError('text_too_long')
        }
        if (data.text.trim() === '') throw new PreviewError('empty_text')
        text = data.text
      }
      const language = parseOptionalLanguage(data.language)
      if (data.auto !== undefined && typeof data.auto !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'translateThought',
        ...(handle !== undefined ? { handle } : {}),
        ...(entryId !== undefined ? { entryId } : {}),
        ...(anchor !== undefined ? { anchor } : {}),
        ...(text !== undefined ? { text } : {}),
        ...(language !== undefined ? { language } : {}),
        ...(data.auto === true ? { auto: true } : {}),
      }
    }
    case 'usages': {
      assertAllowedKeys(data, ['handles'])
      if (data.handles === undefined) {
        return { action: 'usages' }
      }
      if (!Array.isArray(data.handles) || data.handles.length > MAX_USAGES_HANDLES) {
        throw new PreviewError('invalid_request')
      }
      const seen = new Set<string>()
      const handles: string[] = []
      for (const raw of data.handles) {
        const h = parseOptionalHandle(raw)
        if (!h) throw new PreviewError('invalid_request')
        if (seen.has(h)) continue
        seen.add(h)
        handles.push(h)
      }
      return { action: 'usages', handles }
    }
    case 'sendOriginal': {
      assertAllowedKeys(data, ['handle', 'entryId', 'anchor'])
      const handle = parseOptionalHandle(data.handle)
      const entryId = parseOptionalEntryId(data.entryId)
      const anchor = parseOptionalAnchor(data.anchor)
      if (entryId === undefined && anchor === undefined) {
        throw new PreviewError('invalid_entry')
      }
      return {
        action: 'sendOriginal',
        ...(handle !== undefined ? { handle } : {}),
        ...(entryId !== undefined ? { entryId } : {}),
        ...(anchor !== undefined ? { anchor } : {}),
      }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function userContentPlainText(content: readonly UserContent[] | undefined): string {
  if (!Array.isArray(content)) return ''
  const parts: string[] = []
  for (const part of content) {
    if (isRecord(part) && part.type === 'text' && typeof part.text === 'string') {
      parts.push(part.text)
    }
  }
  return parts.join('\n\n')
}

function projectRewritten(
  rewritten: PluginRewritten | undefined,
  content: readonly UserContent[] | undefined,
): WireRewritten | undefined {
  if (!isPluginRewritten(rewritten)) return undefined
  const by: WirePluginAuthor[] = rewritten.by.slice(0, 8).map((item) => ({
    pluginId: safeLine(item.pluginId, 128),
    plugin: safeLine(item.plugin, 128) || safeLine(item.pluginId, 128),
  }))
  const joined = userContentPlainText(content)
  const sent = splitPrompt(joined)
  const sentRaw = `${sent.command}${sent.text}`
  return {
    by,
    original: safeBlock(rewritten.original, MAX_REWRITTEN_CHARS).text,
    sentText: safeBlock(sentRaw, MAX_REWRITTEN_CHARS).text,
  }
}

function projectWindowEntry(
  raw: ThreadEntry | DigestedThreadEntry,
  sessionId: string,
): WireInsightEntry | null {
  if (!isRecord(raw) || typeof raw.id !== 'string' || typeof raw.kind !== 'string') return null
  const entryId = parseEntryId(raw.id)
  if (!entryId || /[\ud800-\udfff]/u.test(entryId)) return null
  const anchor = messageAnchor(sessionId, entryId)
  const at = safeNonNegInt((raw as { at?: unknown }).at) ?? undefined

  switch (raw.kind) {
    case 'user': {
      const content = Array.isArray(raw.content) ? raw.content : []
      const text = safeBlock(userContentPlainText(content), MAX_BODY_CHARS).text
      const rewritten = projectRewritten(raw.rewritten, content)
      return {
        entryId,
        anchor,
        kind: 'user',
        text,
        hasDigest: false,
        translatable: false,
        ...(at !== undefined ? { at } : {}),
        ...(rewritten ? { rewritten } : {}),
      }
    }
    case 'agent': {
      const text = safeBlock(raw.markdown, MAX_BODY_CHARS).text
      return {
        entryId,
        anchor,
        kind: 'agent',
        text,
        hasDigest: false,
        translatable: false,
        ...(raw.streaming === true ? { streaming: true } : {}),
        ...(at !== undefined ? { at } : {}),
      }
    }
    case 'thought': {
      const text = safeBlock(raw.markdown, MAX_BODY_CHARS).text
      const durationMs = safeNonNegInt(raw.durationMs) ?? undefined
      return {
        entryId,
        anchor,
        kind: 'thought',
        text,
        hasDigest: false,
        translatable: text.trim().length > 0 && raw.streaming !== true,
        ...(raw.streaming === true ? { streaming: true } : {}),
        ...(durationMs !== undefined ? { durationMs } : {}),
      }
    }
    case 'tool': {
      const digest = hasToolDigest(raw)
      const title = safeLine(raw.title, MAX_TITLE_CHARS) || 'Tool'
      const desc = safeLine(raw.description, MAX_LINE_CHARS)
      const items = toolContentItems(raw)
      let preview = desc
      if (!preview) {
        for (const item of items) {
          if (isToolContentDigest(item)) {
            preview =
              item.of === 'diff'
                ? `${safeLine(item.path, 160)} (${item.size} B)`
                : `${item.lines} lines (${item.size} B)`
            break
          }
          if (
            item.type === 'markdown' &&
            typeof item.markdown === 'string' &&
            item.markdown.trim()
          ) {
            preview = safeLine(item.markdown, MAX_LINE_CHARS)
            break
          }
          if (item.type === 'diff') {
            preview = safeLine(item.path, 160)
            break
          }
          if (item.type === 'ref') {
            preview = summarizeContentRef(item.ref)
            if (preview) break
          }
        }
      }
      return {
        entryId,
        anchor,
        kind: 'tool',
        title,
        toolKind: typeof raw.toolKind === 'string' ? safeLine(raw.toolKind, 32) : undefined,
        status: typeof raw.status === 'string' ? safeLine(raw.status, 32) : undefined,
        text: preview,
        hasDigest: digest,
        translatable: false,
      }
    }
    case 'plan': {
      const items = Array.isArray(raw.items) ? raw.items : []
      const done = items.filter((item) => isRecord(item) && item.status === 'completed').length
      return {
        entryId,
        anchor,
        kind: 'plan',
        text: `${done}/${items.length}`,
        hasDigest: false,
        translatable: false,
      }
    }
    case 'notice': {
      const title = safeLine(raw.title, MAX_TITLE_CHARS)
      const desc = safeLine(raw.description, MAX_LINE_CHARS)
      return {
        entryId,
        anchor,
        kind: 'notice',
        ...(title ? { title } : {}),
        text: desc || title,
        hasDigest: false,
        translatable: false,
      }
    }
    default: {
      return {
        entryId,
        anchor,
        kind: 'other',
        text: safeLine(raw.kind, 64),
        hasDigest: false,
        translatable: false,
      }
    }
  }
}

function summarizeContentRef(ref: ContentRef | undefined): string {
  if (!isRecord(ref) || typeof ref.kind !== 'string') return ''
  switch (ref.kind) {
    case 'link': {
      const name = safeLine(ref.name, MAX_TITLE_CHARS)
      const uri = safeLine(ref.uri, MAX_URL_CHARS)
      return name && uri && name !== uri ? `${name} (${uri})` : name || uri
    }
    case 'attachment':
      return isRecord(ref.attachment) ? safeLine(ref.attachment.name, MAX_TITLE_CHARS) : ''
    case 'image':
      return safeLine(ref.mimeType, 64) || 'image'
    case 'audio':
    case 'video':
      return safeLine(ref.name, MAX_TITLE_CHARS) || safeLine(ref.mimeType, 64) || ref.kind
    case 'terminal':
    case 'page':
    case 'device':
    case 'plugin':
      return safeLine(ref.name, MAX_TITLE_CHARS) || ref.kind
    case 'unsupported':
      return safeLine(ref.label, MAX_TITLE_CHARS) || 'unsupported'
    default:
      return ''
  }
}

function projectToolContentItem(raw: AnyToolContent): WireFullContentItem | null {
  if (!isRecord(raw) || typeof raw.type !== 'string') return null
  if (isToolContentDigest(raw)) {
    return {
      kind: 'digest',
      ...(raw.of === 'diff'
        ? {
            path: safeLine(raw.path, 260),
            added: safeNonNegInt(raw.added),
            removed: safeNonNegInt(raw.removed),
          }
        : { lines: safeNonNegInt(raw.lines) ?? 0 }),
      size: safeNonNegInt(raw.size) ?? 0,
      truncated: false,
    }
  }
  if (raw.type === 'markdown' && typeof raw.markdown === 'string') {
    const clamped = safeBlock(raw.markdown, MAX_ENTRY_TEXT_CHARS)
    return {
      kind: 'markdown',
      text: clamped.text,
      truncated: clamped.truncated,
    }
  }
  if (raw.type === 'diff') {
    const hasHunks = Array.isArray(raw.hunks) && raw.hunks.length > 0
    const rawOld = hasHunks
      ? raw.hunks!.map((hunk) => hunk.oldText).join('\n---\n')
      : (raw.oldText ?? '')
    const rawNew = hasHunks ? raw.hunks!.map((hunk) => hunk.newText).join('\n---\n') : raw.newText
    const oldClamped = safeBlock(rawOld, MAX_DIFF_SIDE_CHARS)
    const newClamped = safeBlock(rawNew, MAX_DIFF_SIDE_CHARS)
    return {
      kind: 'diff',
      path: safeLine(raw.path, 260),
      oldText: oldClamped.text,
      newText: newClamped.text,
      truncated: oldClamped.truncated || newClamped.truncated,
    }
  }
  if (raw.type === 'ref') {
    const summary = summarizeContentRef(raw.ref)
    if (!summary) return null
    return {
      kind: 'text',
      text: summary,
      truncated: false,
    }
  }
  return null
}

function projectFullEntry(
  raw: ThreadEntry | DigestedThreadEntry,
  sessionId: string,
): WireFullEntry {
  const base = projectWindowEntry(raw, sessionId)
  if (!base) throw new PreviewError('request_failed')
  let text = base.text
  let truncated = false
  let rawInput: string | undefined
  let description: string | undefined
  const contentItems: WireFullContentItem[] = []
  const locations: { path: string; line?: number }[] = []

  if (raw.kind === 'user') {
    const full = safeBlock(userContentPlainText(raw.content), MAX_ENTRY_TEXT_CHARS)
    text = full.text
    truncated = full.truncated
  } else if (raw.kind === 'agent' || raw.kind === 'thought') {
    const full = safeBlock(raw.markdown, MAX_ENTRY_TEXT_CHARS)
    text = full.text
    truncated = full.truncated
  } else if (raw.kind === 'tool') {
    if (typeof raw.description === 'string') {
      description = safeLine(raw.description, MAX_BODY_CHARS)
    }
    if (typeof raw.rawInput === 'string') {
      const clamped = safeBlock(raw.rawInput, MAX_RAW_INPUT_CHARS)
      rawInput = clamped.text
      truncated = truncated || clamped.truncated
    }
    const items = toolContentItems(raw)
    if (items.length > MAX_CONTENT_ITEMS) truncated = true
    for (const item of items.slice(0, MAX_CONTENT_ITEMS)) {
      const projected = projectToolContentItem(item)
      if (!projected) continue
      truncated = truncated || projected.truncated
      contentItems.push(projected)
    }
    if (Array.isArray(raw.locations)) {
      for (const loc of raw.locations.slice(0, MAX_LOCATIONS)) {
        if (!isRecord(loc) || typeof loc.path !== 'string') continue
        const cleanPath = safeLine(loc.path, 260)
        if (!cleanPath) continue
        const line = safeNonNegInt(loc.line) ?? undefined
        locations.push(line !== undefined ? { path: cleanPath, line } : { path: cleanPath })
      }
    }
  } else if (raw.kind === 'plan' && Array.isArray(raw.items)) {
    const lines = raw.items
      .slice(0, MAX_PLAN_ITEMS)
      .filter((item): item is PlanItem => isRecord(item) && typeof item.content === 'string')
      .map((item) => `[${item.status}] ${safeLine(item.content, MAX_LINE_CHARS)}`)
    const full = safeBlock(lines.join('\n'), MAX_ENTRY_TEXT_CHARS)
    text = full.text
    truncated = full.truncated || raw.items.length > MAX_PLAN_ITEMS
  }

  return {
    entryId: base.entryId,
    anchor: base.anchor,
    kind: base.kind,
    text,
    ...(base.title !== undefined ? { title: base.title } : {}),
    ...(base.toolKind !== undefined ? { toolKind: base.toolKind } : {}),
    ...(base.status !== undefined ? { status: base.status } : {}),
    ...(description ? { description } : {}),
    ...(rawInput !== undefined ? { rawInput } : {}),
    hasDigest: base.hasDigest,
    translatable: base.translatable,
    ...(base.durationMs !== undefined ? { durationMs: base.durationMs } : {}),
    ...(base.at !== undefined ? { at: base.at } : {}),
    ...(base.rewritten ? { rewritten: base.rewritten } : {}),
    contentItems,
    locations,
    truncated,
  }
}

function projectRequestTokens(raw: RequestTokens | null | undefined): WireRequestTokens | null {
  if (!isRecord(raw)) return null
  return {
    input: safeNonNegInt(raw.input),
    cacheRead: safeNonNegInt(raw.cacheRead),
    cacheWrite: safeNonNegInt(raw.cacheWrite),
    cacheWrite1h: safeNonNegInt(raw.cacheWrite1h),
    output: safeNonNegInt(raw.output),
    reasoning: safeNonNegInt(raw.reasoning),
  }
}

function projectRequestsSystem(raw: RequestsSystem | null | undefined): WireRequestsSystem | null {
  if (!isRecord(raw)) return null
  const kind =
    raw.kind === 'instructions' ? 'instructions' : raw.kind === 'system' ? 'system' : null
  if (!kind) return null
  const blocks: { preview: string; chars: number }[] = []
  if (Array.isArray(raw.blocks)) {
    for (const block of raw.blocks.slice(0, MAX_SYSTEM_BLOCKS)) {
      if (!isRecord(block)) continue
      const chars = safeNonNegInt(block.chars)
      if (chars === null) continue
      blocks.push({ preview: safeLine(block.preview, MAX_BODY_CHARS), chars })
    }
  }
  const groups: { kind: 'builtin' | 'mcp' | 'other'; name: string; tools: string[] }[] = []
  if (Array.isArray(raw.groups)) {
    for (const group of raw.groups.slice(0, MAX_TOOL_GROUPS)) {
      if (!isRecord(group)) continue
      const gKind =
        group.kind === 'builtin' || group.kind === 'mcp' || group.kind === 'other'
          ? group.kind
          : 'other'
      const name = safeLine(group.name, MAX_TITLE_CHARS)
      const tools = Array.isArray(group.tools)
        ? group.tools
            .slice(0, MAX_TOOLS_PER_GROUP)
            .map((tool) => safeLine(tool, 128))
            .filter(Boolean)
        : []
      if (!name && tools.length === 0) continue
      groups.push({ kind: gKind, name: name || gKind, tools })
    }
  }
  const changes: { at: number | null; added: string[]; removed: string[] }[] = []
  if (Array.isArray(raw.changes)) {
    for (const change of raw.changes.slice(0, MAX_TOOL_CHANGES)) {
      if (!isRecord(change)) continue
      const added = Array.isArray(change.added)
        ? change.added
            .slice(0, MAX_TOOLS_PER_GROUP)
            .map((name) => safeLine(name, 128))
            .filter(Boolean)
        : []
      const removed = Array.isArray(change.removed)
        ? change.removed
            .slice(0, MAX_TOOLS_PER_GROUP)
            .map((name) => safeLine(name, 128))
            .filter(Boolean)
        : []
      changes.push({ at: safeNonNegInt(change.at), added, removed })
    }
  }
  return {
    kind,
    blocks,
    groups,
    toolCount: safeNonNegInt(raw.toolCount),
    changes,
  }
}

function projectOverview(raw: ModelRequestsOverview | null): WireModelRequestsOverview | null {
  if (raw === null) return null
  if (!isRecord(raw) || typeof raw.source !== 'string' || !VALID_SOURCES.has(raw.source)) {
    throw new PreviewError('request_failed')
  }
  const turnCount = isRecord(raw.turns) ? Object.keys(raw.turns).length : null
  return {
    source: raw.source,
    requests: safeNonNegInt(raw.requests),
    costUsd: safeNonNegNumber(raw.costUsd),
    tokens: projectRequestTokens(raw.tokens),
    system: projectRequestsSystem(raw.system),
    turnCount,
  }
}

function projectOutputs(raw: SessionOutputs): WireSessionOutputs {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const artifacts: { id: string; title: string }[] = []
  if (Array.isArray(raw.artifacts)) {
    for (const art of raw.artifacts.slice(0, MAX_ARTIFACTS)) {
      if (!isRecord(art) || typeof art.id !== 'string') continue
      const id = safeLine(art.id, 128)
      if (!id) continue
      const title = safeLine(art.title, MAX_TITLE_CHARS) || id
      artifacts.push({ id, title })
    }
  }
  const references: string[] = []
  if (Array.isArray(raw.references)) {
    for (const ref of raw.references.slice(0, MAX_REFERENCES)) {
      if (typeof ref !== 'string') continue
      const cleaned = safeLine(ref, MAX_URL_CHARS)
      if (!cleaned) continue
      references.push(cleaned)
    }
  }
  const reply =
    typeof raw.reply === 'string' && raw.reply.trim()
      ? safeBlock(raw.reply, MAX_REPLY_CHARS).text
      : null
  const turnMs = safeNonNegInt(raw.turnMs)
  let plan: WirePlanItem[] | null = null
  if (Array.isArray(raw.plan)) {
    plan = []
    for (const item of raw.plan.slice(0, MAX_PLAN_ITEMS)) {
      if (!isRecord(item) || typeof item.content !== 'string') continue
      const content = safeLine(item.content, MAX_LINE_CHARS)
      if (!content) continue
      const priority =
        item.priority === 'high' || item.priority === 'medium' || item.priority === 'low'
          ? item.priority
          : 'medium'
      const status =
        item.status === 'pending' || item.status === 'in_progress' || item.status === 'completed'
          ? item.status
          : 'pending'
      plan.push({ content, priority, status })
    }
  }
  const turnStartedAt = safeNonNegInt(raw.turnStartedAt)
  return { artifacts, references, reply, turnMs, plan, turnStartedAt }
}

function projectEstimatesList(
  raw: ContextDefinitionEstimate[] | null | undefined,
): WireContextDefinitionEstimate[] | null {
  if (raw === null || raw === undefined) return null
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const out: WireContextDefinitionEstimate[] = []
  for (const item of raw.slice(0, MAX_ESTIMATE_ITEMS)) {
    if (!isRecord(item) || typeof item.name !== 'string') continue
    const name = safeLine(item.name, MAX_TITLE_CHARS)
    if (!name) continue
    out.push({ name, tokens: safeNonNegInt(item.tokens) })
  }
  return out
}

function projectContextEstimates(raw: ContextEstimates | null): WireContextEstimates | null {
  if (raw === null) return null
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  return {
    skills: projectEstimatesList(raw.skills),
    mcpServers: projectEstimatesList(raw.mcpServers),
  }
}

function projectSessionUsage(raw: SessionUsage | null | undefined): WireSessionUsage | null {
  if (raw === null || raw === undefined) return null
  if (!isRecord(raw)) return null
  const used = safeNonNegInt(raw.used)
  const size = safeNonNegInt(raw.size)
  if (used === null || size === null) return null
  const autoCompactWindow = safeNonNegInt(raw.autoCompactWindow) ?? undefined

  let cost: WireSessionUsage['cost'] = null
  if (isRecord(raw.cost)) {
    const amount = safeNonNegNumber(raw.cost.amount)
    const currency =
      typeof raw.cost.currency === 'string'
        ? safeLine(raw.cost.currency, 16).toUpperCase() || 'USD'
        : 'USD'
    if (amount !== null) {
      const source = raw.cost.source === 'estimated' ? 'estimated' : 'reported'
      cost = {
        amount,
        currency,
        source,
        ...(raw.cost.partial === true ? { partial: true } : {}),
      }
    }
  }

  let tokens: WireSessionUsage['tokens'] = null
  if (isRecord(raw.tokens)) {
    const total = safeNonNegInt(raw.tokens.total)
    const input = safeNonNegInt(raw.tokens.input)
    const output = safeNonNegInt(raw.tokens.output)
    if (total !== null && input !== null && output !== null) {
      tokens = {
        total,
        input,
        output,
        thought: safeNonNegInt(raw.tokens.thought),
        cacheRead: safeNonNegInt(raw.tokens.cacheRead),
        cacheWrite: safeNonNegInt(raw.tokens.cacheWrite),
      }
    }
  }

  return {
    used,
    size,
    ...(autoCompactWindow !== undefined ? { autoCompactWindow } : {}),
    ...(raw.pending === true ? { pending: true } : {}),
    cost,
    tokens,
  }
}

export function rollupWireUsages(items: readonly WireSessionUsageItem[]): WireFamilyUsageRollup {
  let tokensKnown = 0
  let tokensMissing = 0
  let totalTokens = 0
  let inputTokens = 0
  let outputTokens = 0
  let cacheReadTokens = 0
  let cacheWriteTokens = 0
  let cacheReadKnown = 0
  let cacheWriteKnown = 0

  let costKnown = 0
  let costMissing = 0
  let anyEstimatedPartial = false
  const byCurrency = new Map<string, { amount: number; estimated: boolean }>()

  for (const item of items) {
    const t = item.usage?.tokens ?? null
    if (t) {
      tokensKnown++
      totalTokens += t.total
      inputTokens += t.input + (t.cacheRead ?? 0) + (t.cacheWrite ?? 0)
      outputTokens += t.output
      if (t.cacheRead !== null) {
        cacheReadKnown++
        cacheReadTokens += t.cacheRead
      }
      if (t.cacheWrite !== null) {
        cacheWriteKnown++
        cacheWriteTokens += t.cacheWrite
      }
    } else {
      tokensMissing++
    }

    const c = item.usage?.cost ?? null
    if (c) {
      costKnown++
      if (c.partial) anyEstimatedPartial = true
      const prev = byCurrency.get(c.currency)
      if (prev) {
        prev.amount += c.amount
        prev.estimated = prev.estimated || c.source === 'estimated'
      } else {
        byCurrency.set(c.currency, {
          amount: c.amount,
          estimated: c.source === 'estimated',
        })
      }
    } else {
      costMissing++
    }
  }

  const costs = [...byCurrency.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([currency, info]) => ({
      currency,
      amount: Math.round(info.amount * 1e6) / 1e6,
      estimated: info.estimated,
    }))

  return {
    memberCount: items.length,
    tokensKnown,
    tokensMissing,
    tokensPartial: tokensKnown > 0 && tokensMissing > 0,
    totalTokens: tokensKnown > 0 ? totalTokens : null,
    inputTokens: tokensKnown > 0 ? inputTokens : null,
    outputTokens: tokensKnown > 0 ? outputTokens : null,
    cacheReadTokens: cacheReadKnown > 0 ? cacheReadTokens : null,
    cacheWriteTokens: cacheWriteKnown > 0 ? cacheWriteTokens : null,
    costKnown,
    costMissing,
    costPartial: (costKnown > 0 && costMissing > 0) || anyEstimatedPartial,
    costs,
  }
}

export class ThreadInsightsService {
  private closed = false
  private legacyPageWindow = false
  private readonly anchorsBySession = new Map<string, Map<string, string>>()
  private readonly outlinePosAnchors = new Map<string, Map<number, string>>()
  private readonly handlesBySession = new Map<string, string>()
  private readonly watchedSessions = new Set<string>()
  private readonly outputsRevision = new Map<string, number>()
  private readonly outputsCache = new Map<
    string,
    { revision: number; outputs: WireSessionOutputs }
  >()
  private readonly outputsInFlight = new Map<string, Promise<WireSessionOutputs>>()
  private readonly thoughtCache = new Map<string, CachedThought>()
  private readonly thoughtInFlight = new Map<string, Promise<CachedThought>>()

  constructor(private readonly ctx: ServiceContext) {}

  private rememberAnchor(sessionId: string, entryId: string): string {
    const anchor = messageAnchor(sessionId, entryId)
    let map = this.anchorsBySession.get(sessionId)
    if (!map) {
      map = new Map()
      this.anchorsBySession.set(sessionId, map)
      while (this.anchorsBySession.size > MAX_ANCHOR_SESSIONS) {
        const oldest = this.anchorsBySession.keys().next().value
        if (oldest === undefined) break
        this.anchorsBySession.delete(oldest)
      }
    }
    if (!map.has(anchor) && map.size >= MAX_ANCHORS_PER_SESSION) {
      const oldest = map.keys().next().value
      if (oldest !== undefined) map.delete(oldest)
    }
    map.set(anchor, entryId)
    return anchor
  }

  private rememberOutlinePos(sessionId: string, pos: number, anchor: string): void {
    let map = this.outlinePosAnchors.get(sessionId)
    if (!map) {
      map = new Map()
      this.outlinePosAnchors.set(sessionId, map)
      while (this.outlinePosAnchors.size > MAX_ANCHOR_SESSIONS) {
        const oldest = this.outlinePosAnchors.keys().next().value
        if (oldest === undefined) break
        this.outlinePosAnchors.delete(oldest)
      }
    }
    map.set(pos, anchor)
  }

  private resolveTarget(
    rowId: number,
    handle: string | undefined,
    allowArchived: boolean,
  ): ResolvedSession {
    if (handle !== undefined) {
      const resolved = this.ctx.sessionDirectory?.resolveHandle?.(handle)
      if (!resolved) throw new PreviewError('not_found')
      if (isFakeAgent(resolved.agentId)) throw new PreviewError('operation_restricted')
      if (!allowArchived && resolved.archived) throw new PreviewError('session_closed')
      this.handlesBySession.set(resolved.id, resolved.handle)
      this.watchedSessions.add(resolved.id)
      return { id: resolved.id, handle: resolved.handle, archived: resolved.archived }
    }

    const sessionId = this.ctx.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !parseEntryId(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    if (!allowArchived && !this.ctx.listed(sessionId)) {
      throw new PreviewError('session_closed')
    }
    const summary = this.ctx.sessionDirectory?.get?.(sessionId)
    if (summary) {
      if (isFakeAgent(summary.agentId)) throw new PreviewError('operation_restricted')
      if (!allowArchived && summary.archivedAt != null) throw new PreviewError('session_closed')
      this.handlesBySession.set(sessionId, summary.handle)
      this.watchedSessions.add(sessionId)
      return { id: sessionId, handle: summary.handle, archived: summary.archivedAt != null }
    }
    const knownHandle = this.ctx.sessionDirectory?.handleOf?.(sessionId) ?? ''
    if (typeof this.ctx.recoverySession === 'function') {
      const view = this.ctx.recoverySession(rowId)
      if (view) {
        if (view.id !== sessionId) throw new PreviewError('conflict')
        if (isFakeAgent(view.agentId)) throw new PreviewError('operation_restricted')
      }
    }
    if (knownHandle) this.handlesBySession.set(sessionId, knownHandle)
    this.watchedSessions.add(sessionId)
    return { id: sessionId, handle: knownHandle, archived: false }
  }

  private verifyStillValid(
    rowId: number,
    handle: string | undefined,
    expectedId: string,
    allowArchived: boolean,
  ): void {
    if (this.closed) throw new PreviewError('request_failed')
    if (handle !== undefined) {
      const resolved = this.ctx.sessionDirectory?.resolveHandle?.(handle)
      if (!resolved || resolved.id !== expectedId) throw new PreviewError('conflict')
      if (!allowArchived && resolved.archived) throw new PreviewError('session_closed')
      return
    }
    let current: string
    try {
      current = this.ctx.session(rowId)
    } catch {
      throw new PreviewError('conflict')
    }
    if (current !== expectedId) throw new PreviewError('conflict')
    if (!allowArchived && !this.ctx.listed(expectedId)) {
      throw new PreviewError('session_closed')
    }
    const summary = this.ctx.sessionDirectory?.get?.(expectedId)
    if (summary && !allowArchived && summary.archivedAt != null) {
      throw new PreviewError('session_closed')
    }
  }

  private async resolveEntryId(
    sessionId: string,
    entryId: string | undefined,
    anchor: string | undefined,
  ): Promise<{ entryId: string; anchor: string }> {
    if (entryId !== undefined) {
      const computed = this.rememberAnchor(sessionId, entryId)
      if (anchor !== undefined && anchor !== computed) {
        throw new PreviewError('conflict')
      }
      return { entryId, anchor: computed }
    }
    if (!anchor) throw new PreviewError('invalid_entry')
    const cached = this.anchorsBySession.get(sessionId)?.get(anchor)
    if (cached) return { entryId: cached, anchor }

    // Lazy populate from snapshot + outline when GPUI only holds an opaque thread anchor.
    try {
      const snap = await this.ctx.port.request('sessions.snapshot', { sessionId })
      if (isRecord(snap) && Array.isArray(snap.entries)) {
        for (const item of snap.entries) {
          if (isRecord(item) && typeof item.id === 'string' && parseEntryId(item.id)) {
            this.rememberAnchor(sessionId, item.id)
          }
        }
      }
    } catch {
      // Fall through to outline lookup.
    }
    const fromSnap = this.anchorsBySession.get(sessionId)?.get(anchor)
    if (fromSnap) return { entryId: fromSnap, anchor }

    try {
      const outline = await this.ctx.port.request('sessions.outline', { sessionId })
      if (isRecord(outline) && Array.isArray(outline.entries)) {
        for (const item of outline.entries) {
          if (isRecord(item) && typeof item.entryId === 'string' && parseEntryId(item.entryId)) {
            this.rememberAnchor(sessionId, item.entryId)
          }
        }
      }
    } catch {
      // Fall through to not_found.
    }
    const fromOutline = this.anchorsBySession.get(sessionId)?.get(anchor)
    if (fromOutline) return { entryId: fromOutline, anchor }
    throw new PreviewError('not_found')
  }

  private async handlePageWindow(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'pageWindow' }>,
  ): Promise<WirePageWindowResult> {
    const target = this.resolveTarget(rowId, req.handle, true)
    let rawEntries: (ThreadEntry | DigestedThreadEntry)[]
    let older: number | null
    let newer: number | null

    if (req.before === undefined) {
      const snap = await this.ctx.port.request('sessions.snapshot', { sessionId: target.id })
      this.verifyStillValid(rowId, req.handle, target.id, true)
      if (!isRecord(snap) || !Array.isArray(snap.entries)) {
        throw new PreviewError('request_failed')
      }
      rawEntries = snap.entries as (ThreadEntry | DigestedThreadEntry)[]
      older = safeNonNegInt(snap.older)
      newer = null
    } else {
      let resolvedEntryId = req.entryId
      if (resolvedEntryId === undefined && req.anchor !== undefined) {
        resolvedEntryId = (await this.resolveEntryId(target.id, undefined, req.anchor)).entryId
      }
      const params: {
        sessionId: string
        before: number
        from?: number
        entryId?: string
        alignTurn?: boolean
      } = {
        sessionId: target.id,
        before: req.before,
        ...(req.from !== undefined ? { from: req.from } : {}),
        ...(resolvedEntryId !== undefined ? { entryId: resolvedEntryId } : {}),
        ...(req.alignTurn !== undefined ? { alignTurn: req.alignTurn } : {}),
      }
      let pageWindow: PageWindow
      if (!this.legacyPageWindow) {
        try {
          pageWindow = await this.ctx.port.request('sessions.pageWindow', params)
        } catch (error) {
          if (portErrorCode(error) !== 'unknown_method') throw error
          this.legacyPageWindow = true
          if (req.from === undefined) throw new PreviewError('unsupported_op')
          pageWindow = await this.fetchLegacyWindow(target.id, req.before, req.from)
        }
      } else {
        if (req.from === undefined) throw new PreviewError('unsupported_op')
        pageWindow = await this.fetchLegacyWindow(target.id, req.before, req.from)
      }
      this.verifyStillValid(rowId, req.handle, target.id, true)
      if (!isRecord(pageWindow) || !Array.isArray(pageWindow.entries)) {
        throw new PreviewError('request_failed')
      }
      rawEntries = pageWindow.entries as (ThreadEntry | DigestedThreadEntry)[]
      older = safeNonNegInt(pageWindow.older)
      newer = safeNonNegInt(pageWindow.newer)
    }

    const entries: WireInsightEntry[] = []
    let truncated = false
    for (const raw of rawEntries) {
      const projected = projectWindowEntry(raw, target.id)
      if (!projected) continue
      this.rememberAnchor(target.id, projected.entryId)
      if (entries.length >= MAX_WINDOW_ENTRIES) {
        truncated = true
        break
      }
      entries.push(projected)
    }

    return {
      action: 'pageWindow',
      handle: target.handle,
      entries,
      older,
      newer,
      truncated,
    }
  }

  private async fetchLegacyWindow(
    sessionId: string,
    before: number,
    from: number,
  ): Promise<PageWindow> {
    const bound = Math.min(before, from + LEGACY_WINDOW_LOOKAHEAD)
    if (bound <= from) return { entries: [], older: null, newer: null }
    const page = await this.ctx.port.request('sessions.page', {
      sessionId,
      before: bound,
      from,
    })
    if (!isRecord(page) || !Array.isArray(page.entries)) {
      throw new PreviewError('request_failed')
    }
    return {
      entries: page.entries,
      older: safeNonNegInt(page.older),
      newer: bound < before ? bound : null,
    }
  }

  private async handleEntry(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'entry' }>,
  ): Promise<WireEntryResult> {
    const target = this.resolveTarget(rowId, req.handle, true)
    const { entryId } = await this.resolveEntryId(target.id, req.entryId, req.anchor)
    const full = await this.ctx.port.request('sessions.entry', {
      sessionId: target.id,
      entryId,
    })
    this.verifyStillValid(rowId, req.handle, target.id, true)
    const projected = projectFullEntry(full as ThreadEntry | DigestedThreadEntry, target.id)
    this.rememberAnchor(target.id, projected.entryId)
    return {
      action: 'entry',
      handle: target.handle,
      entry: projected,
    }
  }

  private async handleModelRequestsOverview(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'modelRequestsOverview' }>,
  ): Promise<WireModelRequestsOverviewResult> {
    const target = this.resolveTarget(rowId, req.handle, true)
    const raw = await this.ctx.port.request('sessions.modelRequestsOverview', {
      sessionId: target.id,
    })
    this.verifyStillValid(rowId, req.handle, target.id, true)
    const overview = projectOverview(raw)
    return {
      action: 'modelRequestsOverview',
      handle: target.handle,
      available: overview !== null,
      overview,
    }
  }

  private rememberOutputs(sessionId: string, revision: number, outputs: WireSessionOutputs): void {
    this.outputsCache.delete(sessionId)
    this.outputsCache.set(sessionId, { revision, outputs })
    while (this.outputsCache.size > MAX_OUTPUTS_CACHE) {
      const oldest = this.outputsCache.keys().next().value
      if (oldest === undefined) break
      this.outputsCache.delete(oldest)
    }
  }

  private async handleOutputs(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'outputs' }>,
  ): Promise<WireOutputsResult> {
    const target = this.resolveTarget(rowId, req.handle, true)
    const revision = this.outputsRevision.get(target.id) ?? 0
    const cached = this.outputsCache.get(target.id)
    if (cached && cached.revision === revision) {
      return { action: 'outputs', handle: target.handle, outputs: cached.outputs }
    }

    const key = `${target.id}:${revision}`
    let pending = this.outputsInFlight.get(key)
    if (!pending) {
      pending = this.ctx.port
        .request('sessions.outputs', { sessionId: target.id })
        .then((raw) => {
          const outputs = projectOutputs(raw)
          if (!this.closed && (this.outputsRevision.get(target.id) ?? 0) === revision) {
            this.rememberOutputs(target.id, revision, outputs)
          }
          return outputs
        })
        .finally(() => {
          if (this.outputsInFlight.get(key) === pending) {
            this.outputsInFlight.delete(key)
          }
        })
      this.outputsInFlight.set(key, pending)
    }

    const outputs = await pending
    this.verifyStillValid(rowId, req.handle, target.id, true)
    return {
      action: 'outputs',
      handle: target.handle,
      outputs,
    }
  }

  private async handleOutline(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'outline' }>,
  ): Promise<WireOutlineResult> {
    const target = this.resolveTarget(rowId, req.handle, true)
    const raw = await this.ctx.port.request('sessions.outline', { sessionId: target.id })
    this.verifyStillValid(rowId, req.handle, target.id, true)
    if (!isRecord(raw) || !Array.isArray(raw.entries)) {
      throw new PreviewError('request_failed')
    }
    const entries: WireOutlineEntry[] = []
    const seen = new Set<string>()
    let truncated = false
    for (const item of raw.entries as OutlineEntry[]) {
      if (!isRecord(item)) throw new PreviewError('request_failed')
      const pos = safeNonNegInt(item.pos)
      const entryId = parseEntryId(item.entryId)
      if (
        pos === null ||
        !entryId ||
        /[\ud800-\udfff]/u.test(entryId) ||
        typeof item.text !== 'string' ||
        (item.title !== null && typeof item.title !== 'string') ||
        (item.body !== undefined && typeof item.body !== 'string')
      ) {
        throw new PreviewError('request_failed')
      }
      const anchor = this.rememberAnchor(target.id, entryId)
      this.rememberOutlinePos(target.id, pos, anchor)
      if (seen.has(anchor)) continue
      if (entries.length >= MAX_OUTLINE_ENTRIES) {
        truncated = true
        break
      }
      seen.add(anchor)
      const text = safeLine(item.text, MAX_LINE_CHARS)
      const title = item.title === null ? null : safeLine(item.title, MAX_TITLE_CHARS) || null
      const body = typeof item.body === 'string' ? safeLine(item.body, MAX_BODY_CHARS) : ''
      const at = safeNonNegInt(item.at) ?? undefined
      entries.push({
        pos,
        entryId,
        anchor,
        text,
        title,
        ...(body && body !== text ? { body } : {}),
        ...(at !== undefined ? { at } : {}),
      })
    }
    return {
      action: 'outline',
      handle: target.handle,
      entries,
      truncated,
    }
  }

  private async handleOutlineTitles(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'outlineTitles' }>,
  ): Promise<WireOutlineTitlesResult> {
    const target = this.resolveTarget(rowId, req.handle, false)
    const raw = await this.ctx.port.request('sessions.outlineTitles', { sessionId: target.id })
    this.verifyStillValid(rowId, req.handle, target.id, false)
    if (!isRecord(raw) || !Array.isArray(raw.titles)) {
      throw new PreviewError('request_failed')
    }
    const posMap = this.outlinePosAnchors.get(target.id)
    const titles: WireOutlineTitle[] = []
    for (const item of (raw.titles as OutlineTitle[]).slice(0, MAX_OUTLINE_ENTRIES)) {
      if (!isRecord(item)) continue
      const pos = safeNonNegInt(item.pos)
      if (pos === null || typeof item.title !== 'string') continue
      const title = safeLine(item.title, MAX_TITLE_CHARS)
      if (!title) continue
      const anchor = posMap?.get(pos)
      titles.push(anchor ? { pos, title, anchor } : { pos, title })
    }
    return {
      action: 'outlineTitles',
      handle: target.handle,
      titles,
    }
  }

  private rememberThought(key: string, value: CachedThought): void {
    this.thoughtCache.delete(key)
    this.thoughtCache.set(key, value)
    while (this.thoughtCache.size > MAX_THOUGHT_CACHE) {
      const oldest = this.thoughtCache.keys().next().value
      if (oldest === undefined) break
      this.thoughtCache.delete(oldest)
    }
  }

  private async handleTranslateThought(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'translateThought' }>,
  ): Promise<WireTranslateThoughtResult> {
    const target = this.resolveTarget(rowId, req.handle, false)
    const { entryId, anchor } = await this.resolveEntryId(target.id, req.entryId, req.anchor)
    let text = req.text
    if (text === undefined) {
      const entry = await this.ctx.port.request('sessions.entry', {
        sessionId: target.id,
        entryId,
      })
      this.verifyStillValid(rowId, req.handle, target.id, false)
      if (!isRecord(entry) || entry.kind !== 'thought' || typeof entry.markdown !== 'string') {
        throw new PreviewError('invalid_entry')
      }
      if (entry.markdown.length > THOUGHT_TRANSLATE_MAX_CHARS) {
        throw new PreviewError('text_too_long')
      }
      if (entry.markdown.trim() === '') {
        throw new PreviewError('empty_text')
      }
      text = entry.markdown
    }

    const language = req.language ?? this.ctx.locale()
    const cacheKey = `${target.id}\0${entryId}\0${language}\0${text}`
    const cached = this.thoughtCache.get(cacheKey)
    if (cached) {
      return {
        action: 'translateThought',
        handle: target.handle,
        entryId,
        anchor,
        language,
        translation: cached.translation,
        agent: cached.agent,
        model: cached.model,
        fallbackFrom: cached.fallbackFrom,
        cached: true,
      }
    }

    let pending = this.thoughtInFlight.get(cacheKey)
    if (!pending) {
      pending = this.ctx.port
        .request('sessions.translateThought', {
          sessionId: target.id,
          entryId,
          text,
          language,
          ...(req.auto === true ? { auto: true } : {}),
        })
        .then((res) => {
          if (!isRecord(res) || typeof res.translation !== 'string') {
            throw new PreviewError('request_failed')
          }
          const translation = safeBlock(res.translation, MAX_TRANSLATION_CHARS).text.trim()
          if (!translation) throw new PreviewError('empty_text')
          const result: CachedThought = {
            translation,
            agent: safeLine(res.agent, 64) || 'agent',
            model: typeof res.model === 'string' ? safeLine(res.model, 128) || null : null,
            fallbackFrom:
              typeof res.fallbackFrom === 'string' ? safeLine(res.fallbackFrom, 64) || null : null,
          }
          if (!this.closed) this.rememberThought(cacheKey, result)
          return result
        })
        .finally(() => {
          if (this.thoughtInFlight.get(cacheKey) === pending) {
            this.thoughtInFlight.delete(cacheKey)
          }
        })
      this.thoughtInFlight.set(cacheKey, pending)
    }

    const result = await pending
    this.verifyStillValid(rowId, req.handle, target.id, false)
    return {
      action: 'translateThought',
      handle: target.handle,
      entryId,
      anchor,
      language,
      translation: result.translation,
      agent: result.agent,
      model: result.model,
      fallbackFrom: result.fallbackFrom,
      cached: false,
    }
  }

  private async handleUsages(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'usages' }>,
  ): Promise<WireUsagesResult> {
    const targets: ResolvedSession[] = []
    if (req.handles && req.handles.length > 0) {
      for (const handle of req.handles) {
        targets.push(this.resolveTarget(rowId, handle, true))
      }
    } else {
      targets.push(this.resolveTarget(rowId, undefined, true))
    }

    const sessionIds = targets.map((t) => t.id)
    const raw = await this.ctx.port.request('sessions.usages', { sessionIds })
    if (this.closed) throw new PreviewError('request_failed')
    if (!isRecord(raw) || !Array.isArray(raw.sessions)) {
      throw new PreviewError('request_failed')
    }

    const bySessionId = new Map<string, SessionUsage | null>()
    for (const item of raw.sessions as SessionUsageItem[]) {
      if (!isRecord(item) || typeof item.sessionId !== 'string') continue
      bySessionId.set(item.sessionId, item.usage ?? null)
    }

    const items: WireSessionUsageItem[] = targets.map((target) => ({
      handle: target.handle,
      usage: projectSessionUsage(bySessionId.get(target.id) ?? null),
    }))
    return {
      action: 'usages',
      items,
      rollup: rollupWireUsages(items),
    }
  }

  private async handleContextEstimates(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'contextEstimates' }>,
  ): Promise<WireContextEstimatesResult> {
    const target = this.resolveTarget(rowId, req.handle, false)
    const raw = await this.ctx.port.request('sessions.contextEstimates', {
      sessionId: target.id,
    })
    this.verifyStillValid(rowId, req.handle, target.id, false)
    return {
      action: 'contextEstimates',
      handle: target.handle,
      estimates: projectContextEstimates(raw),
    }
  }

  private async handleSendOriginal(
    rowId: number,
    req: Extract<InsightsRequest, { action: 'sendOriginal' }>,
  ): Promise<WireSendOriginalResult> {
    const target = this.resolveTarget(rowId, req.handle, false)
    const { entryId, anchor } = await this.resolveEntryId(target.id, req.entryId, req.anchor)
    await this.ctx.port.request('sessions.sendOriginal', {
      sessionId: target.id,
      entryId,
    })
    this.verifyStillValid(rowId, req.handle, target.id, false)
    return {
      action: 'sendOriginal',
      handle: target.handle,
      entryId,
      anchor,
      sent: true,
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<WireInsightsResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseToken(token)
    const req = parseRequest(data)
    try {
      switch (req.action) {
        case 'pageWindow':
          return await this.handlePageWindow(rowId, req)
        case 'entry':
          return await this.handleEntry(rowId, req)
        case 'modelRequestsOverview':
          return await this.handleModelRequestsOverview(rowId, req)
        case 'outputs':
          return await this.handleOutputs(rowId, req)
        case 'outline':
          return await this.handleOutline(rowId, req)
        case 'outlineTitles':
          return await this.handleOutlineTitles(rowId, req)
        case 'translateThought':
          return await this.handleTranslateThought(rowId, req)
        case 'usages':
          return await this.handleUsages(rowId, req)
        case 'contextEstimates':
          return await this.handleContextEstimates(rowId, req)
        case 'sendOriginal':
          return await this.handleSendOriginal(rowId, req)
      }
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private invalidateOutputs(sessionId: string): void {
    const nextRev = (this.outputsRevision.get(sessionId) ?? 0) + 1
    this.outputsRevision.set(sessionId, nextRev)
    this.outputsCache.delete(sessionId)
    const prefix = `${sessionId}:`
    for (const key of this.outputsInFlight.keys()) {
      if (key.startsWith(prefix)) this.outputsInFlight.delete(key)
    }
  }

  private clearSessionCaches(sessionId: string): void {
    this.anchorsBySession.delete(sessionId)
    this.outlinePosAnchors.delete(sessionId)
    this.watchedSessions.delete(sessionId)
    this.outputsRevision.delete(sessionId)
    this.outputsCache.delete(sessionId)
    const outPrefix = `${sessionId}:`
    for (const key of this.outputsInFlight.keys()) {
      if (key.startsWith(outPrefix)) this.outputsInFlight.delete(key)
    }
    const thoughtPrefix = `${sessionId}\0`
    for (const key of this.thoughtCache.keys()) {
      if (key.startsWith(thoughtPrefix)) this.thoughtCache.delete(key)
    }
    for (const key of this.thoughtInFlight.keys()) {
      if (key.startsWith(thoughtPrefix)) this.thoughtInFlight.delete(key)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'session.removed') {
      const handle =
        this.handlesBySession.get(event.sessionId) ??
        this.ctx.sessionDirectory?.handleOf?.(event.sessionId)
      const wasTracked = this.watchedSessions.has(event.sessionId)
      this.clearSessionCaches(event.sessionId)
      this.handlesBySession.delete(event.sessionId)
      if (wasTracked && handle) {
        this.ctx.emit(0, { event: 'cleared', handle })
      }
      return
    }

    if (event.type === 'session.summary') {
      const sessionId = event.summary.id
      if (!this.watchedSessions.has(sessionId)) return
      this.invalidateOutputs(sessionId)
      const handle =
        this.handlesBySession.get(sessionId) ?? this.ctx.sessionDirectory?.handleOf?.(sessionId)
      if (handle) {
        this.handlesBySession.set(sessionId, handle)
        this.ctx.emit(0, {
          event: 'stale',
          handle,
          kinds: ['outputs', 'usages', 'modelRequestsOverview'],
        })
      }
      return
    }

    if (event.type === 'session.patches') {
      const sessionId = event.batch.sessionId
      if (!this.watchedSessions.has(sessionId)) return
      let entriesChanged = false
      let statusChanged = false
      for (const patch of event.batch.patches) {
        switch (patch.op) {
          case 'entry.add':
            entriesChanged = true
            if (typeof patch.entry.id === 'string' && parseEntryId(patch.entry.id)) {
              this.rememberAnchor(sessionId, patch.entry.id)
            }
            break
          case 'entry.update':
          case 'entry.appendText':
          case 'entry.appendOutput':
            entriesChanged = true
            if (typeof patch.id === 'string' && parseEntryId(patch.id)) {
              this.rememberAnchor(sessionId, patch.id)
            }
            break
          case 'thread.reset':
            entriesChanged = true
            this.outlinePosAnchors.delete(sessionId)
            break
          case 'thread.truncate':
            entriesChanged = true
            break
          case 'session.update':
            statusChanged = true
            break
        }
      }
      if (!entriesChanged && !statusChanged) return
      this.invalidateOutputs(sessionId)
      const handle =
        this.handlesBySession.get(sessionId) ?? this.ctx.sessionDirectory?.handleOf?.(sessionId)
      if (handle) {
        const kinds: string[] = ['outputs']
        if (entriesChanged) kinds.push('entries', 'outline')
        if (statusChanged) kinds.push('modelRequestsOverview', 'contextEstimates', 'usages')
        this.ctx.emit(0, { event: 'stale', handle, kinds })
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.anchorsBySession.clear()
    this.outlinePosAnchors.clear()
    this.handlesBySession.clear()
    this.watchedSessions.clear()
    this.outputsRevision.clear()
    this.outputsCache.clear()
    this.outputsInFlight.clear()
    this.thoughtCache.clear()
    this.thoughtInFlight.clear()
  }
}
