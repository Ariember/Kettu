// Live Bot Space service for GPUI --live mode. Exposes validated `space.*` actions over
// host `bots.workspace*`, `bots.space*`, `bots.memoryProposals`, `bots.answerMemoryProposal`,
// task delivery/retry/cleanup/archive/unarchive/delete/move/copy/detach, Bot handoff,
// export, cross-computer moveHome, offline zip/folder import, and lifecycle delete with
// strict credential, path, and ownership isolation.
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import { readFile, realpath, stat } from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { inflateRawSync } from 'node:zlib'
import type { AgentStatus, HostEvent, SessionSummary } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import {
  botDeliveryMerged,
  botDeliveryPr,
  botDeliveryStuck,
  botDeliveryWaits,
  isBotDeliveryAction,
  isBotDeliveryPendingDecision,
  type BotDelivery,
  type BotDeliveryAction,
  type BotDeliveryCheck,
  type BotDeliveryStep,
} from '@shared/bot-delivery'
import { BOT_HANDOFF_TEXT_LIMIT } from '@shared/bot-handoff'
import {
  BOT_AVATAR_PALETTES,
  BOT_AVATAR_PRESETS,
  BOT_DESCRIPTION_CHARS,
  BOT_HANDLE_RE,
  BOT_NAME_CHARS,
  BOT_ROLE_CHARS,
  BOT_SPACE_ADD_MAX_BYTES,
  BOT_TERMINAL_STATUSES,
  botChats,
  botSpaceBreadcrumbs,
  botSpaceFolderParent,
  canDeleteBotRequest,
  type BotAvatarPalette,
  type BotAvatarPreset,
  type BotDraft,
  type BotGrantLevel,
  type BotHandoffView,
  type BotHostTarget,
  type BotMemoryProposal,
  type BotRequest,
  type BotRequestSourceKind,
  type BotRequestStatus,
  type BotSpaceBreadcrumb,
  type BotSpaceList,
  type BotView,
  type BotWorkspaceEntry,
  type BotWorkspaceFileContent,
  type BotWorkspaceList,
} from '@shared/bots'
import {
  isMemoryEntryId,
  MEMORY_BODY_CHARS,
  MEMORY_DESCRIPTION_CHARS,
  MEMORY_TITLE_CHARS,
  type MemoryDecision,
  type MemoryEntry,
  type MemoryLayerBackendState,
  type MemoryLayerBackendStatus,
  type MemoryOverview,
  type PluginMemoryBackendInfo,
} from '@shared/memory'
import {
  BUILTIN_MEMORY_BACKEND_ID,
  BUILTIN_MEMORY_CAPABILITIES,
  isValidExternalMemoryUrl,
} from '@shared/plugin-memory'
import {
  MIGRATION_SOURCE_IDS,
  type MigrationApplyResult,
  type MigrationDetectResult,
  type MigrationPlanPreview,
  type MigrationSourceId,
} from '@shared/migration-contract'
import { PortRequestError } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

/** Bounded base64 IPC cap (8 MiB raw -> ~10.7 MiB base64, safely below 16 MiB frame limit). */
export const MAX_SPACE_IPC_BYTES = Math.min(8 * 1024 * 1024, BOT_SPACE_ADD_MAX_BYTES)
export const MAX_EXPORT_IPC_BYTES = 8 * 1024 * 1024
export const MAX_IMPORT_ZIP_BYTES = 8 * 1024 * 1024
export const MAX_IMPORT_UNCOMPRESSED_BYTES = 12 * 1024 * 1024
export const MAX_IMPORT_ENTRY_BYTES = 2 * 1024 * 1024
export const MAX_IMPORT_ENTRIES = 200
export const MAX_IMPORT_PREVIEW_AGE_MS = 5 * 60_000
const MAX_IMPORT_PREVIEWS = 8
const MAX_REQUEST_BATCH = 100
const MAX_SPACE_ENTRIES = 500
const MAX_PROPOSALS = 100
const MAX_HANDOFFS = 100
const MAX_LIST_REQUESTS = 400
const MAX_TARGETS = 64
const MAX_OTHER_BOTS = 200
const MAX_PATH_CHARS = 512
const MAX_FILENAME_CHARS = 200
const MAX_CONTEXT_SUMMARY_CHARS = 4_096
const MAX_INLINE_IMAGE_BYTES = 4 * 1024 * 1024
const REMOTE_MEDIA_PART_BYTES = 256 * 1024
const MAX_MEMORY_QUERY_CHARS = 200
const MAX_MEMORY_PAGE_LIMIT = 100
const DEFAULT_MEMORY_PAGE_LIMIT = 50
const MAX_MEMORY_READ_TITLE_CHARS = 200
const MAX_MEMORY_READ_DESCRIPTION_CHARS = 500
const MAX_MEMORY_READ_BODY_CHARS = 16_000
const INLINE_IMAGE_MIMES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif'])
const VALID_MEMORY_LAYER_STATES = new Set<MemoryLayerBackendState>([
  'ready',
  'needs_setup',
  'disabled',
  'error',
  'missing',
])

const PALETTE_SET = new Set<string>(BOT_AVATAR_PALETTES)
const PRESET_SET = new Set<string>(BOT_AVATAR_PRESETS)
const REQUEST_STATUSES = new Set<BotRequestStatus>([
  'received',
  'queued',
  'waiting_host',
  'running',
  'waiting_user',
  'approval_timeout',
  'delivered',
  'failed',
  'cancelled',
  'expired',
])
const SOURCE_KINDS = new Set<BotRequestSourceKind>([
  'main',
  'mention',
  'handoff',
  'channel',
  'routine',
  'webhook',
])

const SECRET_FILE_RE =
  /(?:^|\/)(?:\.env(?:\..+)?|credentials(?:\..+)?|secrets?(?:\..+)?|auth(?:\..+)?|tokens?(?:\..+)?|id_(?:rsa|ed25519|ecdsa)(?:\.pub)?|.*\.pem|.*\.key|.*\.p12|.*\.pfx|.*\.kdbx|.*(?:api[_-]?key|secret|token|password|credential).*)$/i

const SECRET_CONTENT_RE =
  /(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|sk-[A-Za-z0-9_-]{20,}|ghp_[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9-]{16,})/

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

const USAGE_LIMIT_RE =
  /usage limit|rate limit|quota|too many requests|\b429\b|billing|credit balance|limit has been reached|hit your .*limit/i
const WORKTREE_RE =
  /git worktree|worktree|branch .* already|already checked out|preparing worktree/i
const AUTH_RE =
  /unauthorized|invalid api key|authentication|not logged in|sign in|login required|\b401\b|\b403\b|permission denied/i
const API_RE =
  /badrequesterror|openaiexception|anthropicerror|apierror|econnrefused|etimedout|enotfound|network error|fetch failed|status code 5\d\d|\b50[0234]\b|bad request|invalid_request_error/i
const TIMEOUT_RE = /timed?\s*out|timeout|deadline exceeded/i
const SESSION_LOST_RE =
  /work session no longer exists|work session closed before finishing|before its work session started|session not found/i

const ALLOWED_KEYS: Readonly<Record<string, ReadonlySet<string>>> = {
  'space.list': new Set(['action', 'botId']),
  'space.folderList': new Set(['action', 'botId', 'path']),
  'space.read': new Set(['action', 'botId', 'path']),
  'space.add': new Set(['action', 'botId', 'name', 'base64']),
  'space.clean': new Set(['action', 'botId', 'path', 'confirmed']),
  'space.reveal': new Set(['action', 'botId', 'path']),
  'space.memoryProposals': new Set(['action', 'botId']),
  'space.answerMemoryProposal': new Set(['action', 'botId', 'sessionId', 'entryId', 'decision']),
  'space.memoryList': new Set(['action', 'botId', 'query', 'offset', 'limit']),
  'space.memoryGet': new Set(['action', 'botId', 'id']),
  'space.memorySave': new Set([
    'action',
    'botId',
    'id',
    'title',
    'description',
    'body',
    'expectedUpdatedAt',
  ]),
  'space.memoryRemove': new Set(['action', 'botId', 'id', 'confirmed', 'expectedUpdatedAt']),
  'space.listTasks': new Set(['action', 'botId']),
  'space.deliveryAction': new Set(['action', 'botId', 'requestId', 'deliveryAction']),
  'space.retryPending': new Set(['action', 'botId', 'requestId']),
  'space.moveToFront': new Set(['action', 'botId', 'requestId']),
  'space.moveRequest': new Set(['action', 'botId', 'requestId', 'hostId']),
  'space.archiveDone': new Set(['action', 'botId']),
  'space.archiveRequests': new Set(['action', 'botId', 'requestIds']),
  'space.unarchiveRequests': new Set(['action', 'botId', 'requestIds']),
  'space.cleanupRequests': new Set(['action', 'botId', 'requestIds', 'confirmed']),
  'space.deleteRequests': new Set(['action', 'botId', 'requestIds', 'confirmed']),
  'space.copyAsMySession': new Set(['action', 'botId', 'requestId', 'confirmed']),
  'space.detachSession': new Set(['action', 'botId', 'requestId']),
  'space.handoff': new Set([
    'action',
    'botId',
    'targetBotId',
    'text',
    'contextSummary',
    'sourceSessionId',
  ]),
  'space.exportBot': new Set(['action', 'botId']),
  'space.listTargets': new Set(['action', 'botId', 'force']),
  'space.moveHome': new Set(['action', 'botId', 'hostId', 'confirmed']),
  'space.inspectImport': new Set(['action', 'kind', 'label', 'base64', 'files', 'skippedSymlinks']),
  'space.applyImport': new Set(['action', 'importId', 'name', 'handle', 'agentId', 'confirmed']),
  'space.migrationDetect': new Set(['action']),
  'space.migrationScan': new Set(['action', 'source']),
  'space.migrationCancelScan': new Set(['action']),
  'space.migrationApply': new Set(['action', 'planId', 'botId', 'name', 'handle', 'confirmed']),
  'space.deleteBot': new Set(['action', 'botId', 'keepSessions', 'confirmed']),
}

export interface WireSpaceEntry {
  name: string
  path: string
  kind: 'file' | 'folder'
  size: number
  itemCount: number
  updatedAt: number
}

export interface WireSpaceList {
  action: 'space.list'
  botId: string
  totalBytes: number
  notes: WireSpaceEntry[]
  inbox: WireSpaceEntry[]
  temp: WireSpaceEntry[]
  canReveal: boolean
}

export interface WireFolderList {
  action: 'space.folderList'
  botId: string
  currentPath: string
  parentPath: string | null
  breadcrumbs: BotSpaceBreadcrumb[]
  totalBytes: number
  entries: WireSpaceEntry[]
}

export interface WireSpaceFileContent {
  action: 'space.read'
  botId: string
  path: string
  content: string
  truncated: boolean
  size: number
  binary: boolean
  mediaKind: 'image' | 'video' | 'audio' | 'document' | null
  mediaMimeType: string | null
  imageDataUrl: string | null
  mediaTooLarge: boolean
}

export interface WireMemoryProposal {
  sessionId: string
  entryId: string
  title: string
  description: string
  createdAt: number
}

export interface WireBotMemoryCapabilities {
  semanticSearch: boolean
  write: boolean
  update: boolean
  delete: boolean
}

export interface WireBotMemoryLayerStatus {
  backendId: string
  backendName: string
  external: boolean
  overridden: boolean
  state: MemoryLayerBackendState
  capabilities: WireBotMemoryCapabilities
}

export interface WireBotMemoryEntry {
  id: string
  title: string
  description: string
  body: string
  createdAt: number
  updatedAt: number
  sourceAgentId: string | null
  sourceKind: 'user' | 'agent' | 'plugin'
  readOnly: boolean
  externalUrl?: string
}

export interface WireBotMemoryList {
  action: 'space.memoryList'
  botId: string
  enabled: boolean
  layer: WireBotMemoryLayerStatus
  items: WireBotMemoryEntry[]
  hasMore: boolean
  total?: number
  mode?: 'keyword' | 'semantic'
}

export type WireDeliveryOutcomeKind =
  'merged' | 'waitsMerge' | 'choose' | 'stuck' | 'discarded' | 'delivering' | 'empty' | 'handled'

export interface WireBotDelivery {
  summary: string
  checks: BotDeliveryCheck[]
  checksMs: number | null
  rule: string | null
  steps: BotDeliveryStep[]
  base: string | null
  added: number | null
  removed: number | null
  files: number | null
  held: boolean
  choice: 'discard' | 'push_pr' | 'merge' | null
  cleanedAt: number | null
  empty: boolean
  stoppedAt: number | null
  passedAt: number | null
  reportedAt: number
  prNumber: number | null
  outcomeKind: WireDeliveryOutcomeKind
  needsChoice: boolean
  canHold: boolean
  canContinue: boolean
  stuckStep: string | null
  stuckFailed: boolean
}

export interface WireRichBotRequest {
  id: string
  botId: string
  title: string
  status: BotRequestStatus
  sourceKind: BotRequestSourceKind
  projectName: string
  branch: string | null
  workspace: boolean
  extraFolder: boolean
  remoteHost: boolean
  targetHostId: string | null
  targetHostName: string
  agentId: string
  level: BotGrantLevel | null
  sessionId: string | null
  summary: string | null
  waitingTitle: string | null
  errorKind:
    | 'usage_limit'
    | 'worktree'
    | 'auth'
    | 'api'
    | 'timeout'
    | 'session_lost'
    | 'expired'
    | 'failed'
    | null
  worktree: boolean
  createdAt: number
  updatedAt: number
  startedAt: number | null
  endedAt: number | null
  archived: boolean
  archivedAt: number | null
  canArchive: boolean
  canDelete: boolean
  canRetry: boolean
  canMoveToFront: boolean
  canMoveHost: boolean
  needsCleanupConfirm: boolean
  hasUndeliveredWorktree: boolean
  delivery: WireBotDelivery | null
}

export interface WireBotHandoff {
  id: string
  fromBotId: string | null
  fromBotName: string | null
  toBotId: string
  toBotName: string
  title: string
  status: 'running' | 'completed' | 'failed'
  createdAt: number
  endedAt: number | null
}

export interface WireHostTarget {
  hostId: string | null
  name: string
  platform: string
  online: boolean
  self: boolean
}

export interface WireOtherBot {
  id: string
  name: string
  handle: string
  paused: boolean
}

export interface WireImportPreview {
  action: 'space.inspectImport'
  importId: string
  kind: 'zip' | 'folder'
  sourceLabel: string
  proposedName: string
  proposedHandle: string
  description: string
  palette: BotAvatarPalette
  preset: BotAvatarPreset
  agentId: string | null
  roleSource: 'ROLE.md' | 'SOUL.md' | 'none'
  rolePreview: string
  roleBytes: number
  memoryCount: number
  memoryTitles: string[]
  spaceFileCount: number
  spaceFileNames: string[]
  skippedSecrets: string[]
  traversalRejectedCount: number
  skippedSymlinks: number
}

interface ParsedMemoryImport {
  title: string
  description: string
  body: string
}

interface ParsedSpaceFileImport {
  name: string
  bytes: Uint8Array
}

interface StagedImport {
  importId: string
  expiresAt: number
  description: string
  palette: BotAvatarPalette
  preset: BotAvatarPreset
  agentId: AgentId | null
  roleMarkdown: string
  memories: ParsedMemoryImport[]
  spaceFiles: ParsedSpaceFileImport[]
}

interface StagedMigrationPlan {
  planId: string
  expiresAt: number
  preview: MigrationPlanPreview
}

const MIGRATION_SOURCES = new Set<string>(MIGRATION_SOURCE_IDS)

export interface BotSpaceServiceOptions {
  now?: () => number
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(raw: Record<string, unknown>, action: string): void {
  const allowed = ALLOWED_KEYS[action]
  if (!allowed) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function isForbiddenMultilineCode(code: number): boolean {
  return (
    code <= 0x08 ||
    code === 0x0b ||
    code === 0x0c ||
    (code >= 0x0e && code <= 0x1f) ||
    (code >= 0x7f && code <= 0x9f)
  )
}

function hasMultilineForbidden(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < value.length ? value.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        i++
        continue
      }
      return true
    }
    if ((code >= 0xdc00 && code <= 0xdfff) || isForbiddenMultilineCode(code)) {
      return true
    }
  }
  return false
}

function cleanSingleLine(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
    .slice(0, maxLen)
}

function cleanMultiline(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const normalized = value.replace(/\r\n/g, '\n')
  if (!hasMultilineForbidden(normalized)) return normalized.slice(0, maxLen)
  let out = ''
  for (let i = 0; i < normalized.length && out.length < maxLen; i++) {
    const code = normalized.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < normalized.length ? normalized.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += normalized.slice(i, i + 2)
        i++
      }
      continue
    }
    if ((code >= 0xdc00 && code <= 0xdfff) || isForbiddenMultilineCode(code)) {
      continue
    }
    out += normalized[i]!
  }
  return out.slice(0, maxLen)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optNonNegInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function safeId(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function isRealAgent(agentId: unknown): agentId is AgentId {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

function parseRelativePath(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_path')
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > MAX_PATH_CHARS ||
    hasControlOrSurrogate(trimmed) ||
    trimmed.includes('\\') ||
    trimmed.startsWith('/') ||
    /^[a-zA-Z]:/.test(trimmed)
  ) {
    throw new PreviewError('invalid_path')
  }
  const segments = trimmed.split('/')
  for (const seg of segments) {
    if (!seg || seg === '.' || seg === '..') throw new PreviewError('invalid_path')
  }
  return segments.join('/')
}

function parseOptionalRelativePath(value: unknown): string | undefined {
  if (value === undefined || value === null || value === '') return undefined
  return parseRelativePath(value)
}

function parseFileName(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_path')
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > MAX_FILENAME_CHARS ||
    hasControlOrSurrogate(trimmed) ||
    trimmed.includes('/') ||
    trimmed.includes('\\') ||
    trimmed === '.' ||
    trimmed === '..' ||
    /^[a-zA-Z]:/.test(trimmed)
  ) {
    throw new PreviewError('invalid_path')
  }
  return trimmed
}

function sanitizeExportName(rawName: unknown, fallback = 'bot-export.zip'): string {
  const base = typeof rawName === 'string' ? rawName : ''
  const cleaned = base
    .replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ')
    .replace(/[\\/:*?"<>|]/g, '')
    .trim()
    .slice(0, 96)
    .replace(/^[.\s]+|[.\s]+$/g, '')
  if (!cleaned) return fallback
  const stem = (cleaned.split('.')[0] ?? '').toUpperCase()
  if (WINDOWS_RESERVED.has(stem)) return fallback
  return cleaned.toLowerCase().endsWith('.zip') ? cleaned : `${cleaned}.zip`
}

function decodeBase64Strict(value: unknown, maxBytes: number): Uint8Array {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const maxEncoded = Math.ceil(maxBytes / 3) * 4
  if (value.length > maxEncoded) throw new PreviewError('invalid_request')
  if (value.length === 0) return new Uint8Array(0)
  if (value.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(value)) {
    throw new PreviewError('invalid_request')
  }
  const buf = Buffer.from(value, 'base64')
  if (buf.byteLength > maxBytes) throw new PreviewError('invalid_request')
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)
}

function parseRequestIds(value: unknown): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > MAX_REQUEST_BATCH) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of value) {
    const id = safeId(item)
    if (!seen.has(id)) {
      seen.add(id)
      out.push(id)
    }
  }
  if (out.length === 0) throw new PreviewError('invalid_request')
  return out
}

function classifyError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (error instanceof PortRequestError) {
    if (error.code === 'conflict') return 'conflict'
    if (error.code === 'forbidden' || error.code === 'restricted') return 'operation_restricted'
    if (error.code === 'not_found') return 'not_found'
    if (error.code === 'invalid_params') return 'invalid_request'
    if (error.code === 'unavailable') return 'agent_unavailable'
  }
  return toSafeErrorCode(error, fallback)
}

function projectSpaceEntry(entry: BotWorkspaceEntry): WireSpaceEntry | null {
  if (!entry || typeof entry.path !== 'string' || typeof entry.name !== 'string') return null
  const safePath = entry.path.replace(/\\/g, '/').trim()
  if (!safePath || hasControlOrSurrogate(safePath) || safePath.includes('..')) return null
  return {
    name: cleanSingleLine(entry.name, MAX_FILENAME_CHARS) || safePath,
    path: safePath.slice(0, MAX_PATH_CHARS),
    kind: entry.kind === 'folder' ? 'folder' : 'file',
    size: nonNegInt(entry.size),
    itemCount: nonNegInt(entry.itemCount),
    updatedAt: nonNegInt(entry.updatedAt),
  }
}

function projectSpaceEntries(entries: readonly BotWorkspaceEntry[] | undefined): WireSpaceEntry[] {
  if (!Array.isArray(entries)) return []
  const out: WireSpaceEntry[] = []
  for (const raw of entries) {
    const projected = projectSpaceEntry(raw)
    if (projected) out.push(projected)
    if (out.length >= MAX_SPACE_ENTRIES) break
  }
  return out
}

function sniffImageMime(data: Uint8Array): string | null {
  if (
    data.byteLength >= 8 &&
    data[0] === 0x89 &&
    data[1] === 0x50 &&
    data[2] === 0x4e &&
    data[3] === 0x47 &&
    data[4] === 0x0d &&
    data[5] === 0x0a &&
    data[6] === 0x1a &&
    data[7] === 0x0a
  ) {
    return 'image/png'
  }
  if (data.byteLength >= 3 && data[0] === 0xff && data[1] === 0xd8 && data[2] === 0xff) {
    return 'image/jpeg'
  }
  if (
    data.byteLength >= 6 &&
    data[0] === 0x47 &&
    data[1] === 0x49 &&
    data[2] === 0x46 &&
    data[3] === 0x38 &&
    (data[4] === 0x37 || data[4] === 0x39) &&
    data[5] === 0x61
  ) {
    return 'image/gif'
  }
  if (
    data.byteLength >= 12 &&
    data[0] === 0x52 &&
    data[1] === 0x49 &&
    data[2] === 0x46 &&
    data[3] === 0x46 &&
    data[8] === 0x57 &&
    data[9] === 0x45 &&
    data[10] === 0x42 &&
    data[11] === 0x50
  ) {
    return 'image/webp'
  }
  return null
}

function projectBotMemoryLayerStatus(
  layer: MemoryLayerBackendStatus | undefined,
  backends: readonly PluginMemoryBackendInfo[] | undefined,
): WireBotMemoryLayerStatus {
  const backendId =
    layer && typeof layer.backendId === 'string' && !hasControlOrSurrogate(layer.backendId)
      ? layer.backendId
      : BUILTIN_MEMORY_BACKEND_ID
  const external = backendId !== BUILTIN_MEMORY_BACKEND_ID
  const info = backends?.find((b) => b.id === backendId)
  const backendName = external
    ? cleanSingleLine(info?.name ?? backendId, 80) || backendId
    : 'Built-in'
  const state: MemoryLayerBackendState =
    layer && VALID_MEMORY_LAYER_STATES.has(layer.state) ? layer.state : 'ready'
  const caps = layer?.capabilities ?? (external ? null : BUILTIN_MEMORY_CAPABILITIES)
  return {
    backendId,
    backendName,
    external,
    overridden: layer?.overridden === true,
    state,
    capabilities: {
      semanticSearch: caps?.semanticSearch === true,
      write: caps?.write === true,
      update: caps?.update === true,
      delete: caps?.delete === true,
    },
  }
}

function projectMemoryEntry(raw: unknown): WireBotMemoryEntry | null {
  if (!isRecord(raw) || !isMemoryEntryId(raw.id)) return null
  const title = cleanSingleLine(raw.title, MAX_MEMORY_READ_TITLE_CHARS)
  if (!title) return null
  const description = cleanSingleLine(raw.description, MAX_MEMORY_READ_DESCRIPTION_CHARS)
  const body = cleanMultiline(raw.body, MAX_MEMORY_READ_BODY_CHARS)
  const sourceRec = isRecord(raw.source) ? raw.source : null
  const rawAgent = sourceRec?.agentId
  const rawSession = sourceRec?.sessionId
  let sourceKind: 'user' | 'agent' | 'plugin' = 'user'
  let sourceAgentId: string | null = null
  if (typeof rawSession === 'string' && rawSession.startsWith('plugin:')) {
    sourceKind = 'plugin'
  } else if (typeof rawAgent === 'string' && isAgentId(rawAgent)) {
    sourceKind = 'agent'
    sourceAgentId = rawAgent
  }
  const externalUrl =
    typeof raw.externalUrl === 'string' && isValidExternalMemoryUrl(raw.externalUrl)
      ? raw.externalUrl
      : undefined
  return {
    id: raw.id,
    title,
    description,
    body,
    createdAt: nonNegInt(raw.createdAt),
    updatedAt: nonNegInt(raw.updatedAt),
    sourceAgentId,
    sourceKind,
    readOnly: raw.readOnly === true,
    ...(externalUrl ? { externalUrl } : {}),
  }
}

function projectProposals(
  proposals: readonly BotMemoryProposal[] | undefined,
): WireMemoryProposal[] {
  if (!Array.isArray(proposals)) return []
  const out: WireMemoryProposal[] = []
  for (const item of proposals) {
    if (!item || typeof item.sessionId !== 'string' || typeof item.entryId !== 'string') continue
    if (hasControlOrSurrogate(item.sessionId) || hasControlOrSurrogate(item.entryId)) continue
    out.push({
      sessionId: item.sessionId,
      entryId: item.entryId,
      title: cleanSingleLine(item.title, MEMORY_TITLE_CHARS) || 'Memory proposal',
      description: cleanSingleLine(item.description, MEMORY_DESCRIPTION_CHARS),
      createdAt: nonNegInt(item.createdAt),
    })
    if (out.length >= MAX_PROPOSALS) break
  }
  return out
}

function classifyRequestErrorKind(request: BotRequest): WireRichBotRequest['errorKind'] {
  if (request.status === 'approval_timeout') return 'timeout'
  if (request.status === 'expired') return 'expired'
  if (request.status !== 'failed') return null
  const err = typeof request.error === 'string' ? request.error.trim() : ''
  if (!err) return request.sessionId === null ? 'session_lost' : 'failed'
  if (USAGE_LIMIT_RE.test(err)) return 'usage_limit'
  if (WORKTREE_RE.test(err)) return 'worktree'
  if (AUTH_RE.test(err)) return 'auth'
  if (API_RE.test(err)) return 'api'
  if (TIMEOUT_RE.test(err)) return 'timeout'
  if (SESSION_LOST_RE.test(err)) return 'session_lost'
  return 'failed'
}

function deliveryOutcomeKind(delivery: BotDelivery): WireDeliveryOutcomeKind {
  if (delivery.empty === true) return 'empty'
  if (delivery.choice === 'discard') return 'discarded'
  if (botDeliveryMerged(delivery)) return 'merged'
  if (delivery.passedAt !== undefined) return 'handled'
  const stuck = botDeliveryStuck(delivery)
  if (stuck) return 'stuck'
  if (botDeliveryWaits(delivery)) return 'choose'
  if (delivery.held === true) return 'waitsMerge'
  if (delivery.steps.some((step) => step.state === 'running')) return 'delivering'
  if (botDeliveryPr(delivery) !== null) return 'waitsMerge'
  return 'delivering'
}

function projectDelivery(delivery: BotDelivery | null | undefined): WireBotDelivery | null {
  if (!delivery) return null
  const stuck = botDeliveryStuck(delivery)
  const outcomeKind = deliveryOutcomeKind(delivery)
  const needsChoice = isBotDeliveryPendingDecision(delivery)
  const prNumber = botDeliveryPr(delivery)
  const mergeRunningOrPending = delivery.steps.some(
    (s) => s.kind === 'merge' && (s.state === 'todo' || s.state === 'running'),
  )
  const canHold =
    !delivery.held &&
    !delivery.empty &&
    delivery.choice !== 'discard' &&
    !botDeliveryMerged(delivery) &&
    delivery.cleanedAt === undefined &&
    mergeRunningOrPending
  const canContinue =
    delivery.held === true &&
    !delivery.empty &&
    delivery.choice !== 'discard' &&
    !botDeliveryMerged(delivery) &&
    delivery.cleanedAt === undefined
  return {
    summary: cleanSingleLine(delivery.summary, 240),
    checks: (delivery.checks ?? []).slice(0, 8).map((c) => ({
      name: cleanSingleLine(c.name, 64),
      ok: c.ok === true,
      ...(typeof c.count === 'number' && Number.isSafeInteger(c.count) && c.count > 0
        ? { count: c.count }
        : {}),
    })),
    checksMs: optNonNegInt(delivery.checksMs),
    rule: delivery.rule ? cleanSingleLine(delivery.rule, 300) : null,
    steps: (delivery.steps ?? []).slice(0, 8).map((s) => ({
      kind: s.kind,
      state: s.state,
      ...(s.pr !== undefined ? { pr: nonNegInt(s.pr) } : {}),
      ...(s.passed !== undefined ? { passed: nonNegInt(s.passed) } : {}),
      ...(s.total !== undefined ? { total: nonNegInt(s.total) } : {}),
      ...(s.into ? { into: cleanSingleLine(s.into, 120) } : {}),
    })),
    base: delivery.base ? cleanSingleLine(delivery.base, 120) : null,
    added: optNonNegInt(delivery.added),
    removed: optNonNegInt(delivery.removed),
    files: optNonNegInt(delivery.files),
    held: delivery.held === true,
    choice: delivery.choice ?? null,
    cleanedAt: optNonNegInt(delivery.cleanedAt),
    empty: delivery.empty === true,
    stoppedAt: optNonNegInt(delivery.stoppedAt),
    passedAt: optNonNegInt(delivery.passedAt),
    reportedAt: nonNegInt(delivery.reportedAt),
    prNumber,
    outcomeKind,
    needsChoice,
    canHold,
    canContinue,
    stuckStep: stuck ? stuck.step.kind : null,
    stuckFailed: stuck ? stuck.failed : false,
  }
}

function hasUndeliveredWorktree(request: BotRequest): boolean {
  if (!request.worktree || !request.sessionId) return false
  if (!request.delivery) return true
  return !botDeliveryMerged(request.delivery) && request.delivery.cleanedAt === undefined
}

function needsCleanupConfirm(request: BotRequest): boolean {
  if (request.status === 'delivered' && !botDeliveryWaits(request.delivery)) return false
  return (
    hasUndeliveredWorktree(request) ||
    !BOT_TERMINAL_STATUSES.has(request.status) ||
    request.status === 'approval_timeout' ||
    (request.status === 'delivered' && botDeliveryWaits(request.delivery))
  )
}

function canArchiveRequest(request: BotRequest): boolean {
  if (request.archivedAt !== null) return false
  if (request.status === 'delivered' && botDeliveryWaits(request.delivery)) return false
  return BOT_TERMINAL_STATUSES.has(request.status) || request.status === 'approval_timeout'
}

function isInterruptedWaiting(request: BotRequest): boolean {
  return (
    request.status === 'waiting_user' &&
    !request.escalatedEntryId &&
    !request.waitingTitle &&
    request.waitingUserSince === undefined &&
    request.askedAt === undefined
  )
}

function canRetryRequest(request: BotRequest): boolean {
  if (request.archivedAt !== null) return false
  return (
    request.status === 'failed' ||
    request.status === 'approval_timeout' ||
    request.status === 'cancelled' ||
    request.status === 'expired' ||
    isInterruptedWaiting(request)
  )
}

function projectRichRequest(request: BotRequest): WireRichBotRequest | null {
  if (!request || typeof request.id !== 'string' || !request.id) return null
  if (hasControlOrSurrogate(request.id) || hasControlOrSurrogate(request.botId)) return null
  const status = REQUEST_STATUSES.has(request.status) ? request.status : 'failed'
  const sourceKind = SOURCE_KINDS.has(request.source?.kind) ? request.source.kind : 'main'
  const delivery = projectDelivery(request.delivery)
  const archived = request.archivedAt !== null
  const level: BotGrantLevel | null =
    request.level === 'read' ||
    request.level === 'write' ||
    request.level === 'commands' ||
    request.level === 'full'
      ? request.level
      : null
  return {
    id: request.id,
    botId: request.botId,
    title: cleanSingleLine(request.title, 200) || 'Work session',
    status,
    sourceKind,
    projectName: cleanSingleLine(request.projectName, 120),
    branch: request.branch ? cleanSingleLine(request.branch, 120) : null,
    workspace: request.workspace === true,
    extraFolder: request.extraFolder === true,
    remoteHost: request.targetHostId !== null,
    targetHostId:
      typeof request.targetHostId === 'string' && !hasControlOrSurrogate(request.targetHostId)
        ? request.targetHostId
        : null,
    targetHostName: cleanSingleLine(request.targetHostName, 120),
    agentId: typeof request.agentId === 'string' ? request.agentId : '',
    level,
    sessionId:
      typeof request.sessionId === 'string' && !hasControlOrSurrogate(request.sessionId)
        ? request.sessionId
        : null,
    summary: request.summary ? cleanSingleLine(request.summary, 400) : null,
    waitingTitle: request.waitingTitle ? cleanSingleLine(request.waitingTitle, 200) : null,
    errorKind: classifyRequestErrorKind(request),
    worktree: request.worktree === true,
    createdAt: nonNegInt(request.createdAt),
    updatedAt: nonNegInt(request.updatedAt),
    startedAt: optNonNegInt(request.startedAt),
    endedAt: optNonNegInt(request.endedAt),
    archived,
    archivedAt: optNonNegInt(request.archivedAt),
    canArchive: canArchiveRequest(request),
    canDelete: canDeleteBotRequest(request),
    canRetry: canRetryRequest(request),
    canMoveToFront: !archived && status === 'queued',
    canMoveHost: !archived && status === 'waiting_host',
    needsCleanupConfirm: needsCleanupConfirm(request),
    hasUndeliveredWorktree: hasUndeliveredWorktree(request),
    delivery,
  }
}

function projectHandoffs(
  handoffs: readonly BotHandoffView[] | undefined,
  botNames: ReadonlyMap<string, string>,
): WireBotHandoff[] {
  if (!Array.isArray(handoffs)) return []
  const out: WireBotHandoff[] = []
  for (const h of handoffs) {
    if (!h || typeof h.id !== 'string' || hasControlOrSurrogate(h.id)) continue
    if (typeof h.toBotId !== 'string' || hasControlOrSurrogate(h.toBotId)) continue
    const fromBotId =
      typeof h.fromBotId === 'string' && !hasControlOrSurrogate(h.fromBotId) ? h.fromBotId : null
    out.push({
      id: h.id,
      fromBotId,
      fromBotName: fromBotId ? (botNames.get(fromBotId) ?? null) : null,
      toBotId: h.toBotId,
      toBotName: botNames.get(h.toBotId) ?? h.toBotId,
      title: cleanSingleLine(h.title, 200) || 'Handoff',
      status:
        h.status === 'running' || h.status === 'completed' || h.status === 'failed'
          ? h.status
          : 'failed',
      createdAt: nonNegInt(h.createdAt),
      endedAt: optNonNegInt(h.endedAt),
    })
    if (out.length >= MAX_HANDOFFS) break
  }
  return out
}

function projectTargets(targets: readonly BotHostTarget[] | undefined): WireHostTarget[] {
  if (!Array.isArray(targets)) return []
  const out: WireHostTarget[] = []
  for (const t of targets) {
    if (
      !t ||
      (t.hostId !== null && (typeof t.hostId !== 'string' || hasControlOrSurrogate(t.hostId)))
    ) {
      continue
    }
    out.push({
      hostId: t.hostId,
      name: cleanSingleLine(t.name, 120) || (t.self ? 'This computer' : 'Computer'),
      platform: cleanSingleLine(t.platform, 24) || 'linux',
      online: t.online === true,
      self: t.self === true,
    })
    if (out.length >= MAX_TARGETS) break
  }
  return out
}

function slugifyHandle(input: string): string {
  let out = ''
  let prevDash = false
  for (const ch of input.trim().toLowerCase()) {
    if (/[a-z0-9]/.test(ch)) {
      out += ch
      prevDash = false
    } else if ((ch === '-' || ch === '_' || /\s/.test(ch)) && out.length > 0 && !prevDash) {
      out += '-'
      prevDash = true
    }
    if (out.length >= 32) break
  }
  while (out.endsWith('-')) out = out.slice(0, -1)
  if (!out || !BOT_HANDLE_RE.test(out)) return 'imported-bot'
  return out
}

function dedupeIdentity(
  rawName: string,
  rawHandle: string,
  existing: readonly { name: string; handle: string }[],
): { name: string; handle: string } {
  const existingHandles = new Set(existing.map((b) => b.handle.toLowerCase()))
  const baseName = cleanSingleLine(rawName, BOT_NAME_CHARS) || 'Imported Bot'
  const baseHandle = BOT_HANDLE_RE.test(rawHandle)
    ? rawHandle
    : slugifyHandle(rawHandle || baseName)
  if (!existingHandles.has(baseHandle)) {
    return { name: baseName, handle: baseHandle }
  }
  for (let suffix = 2; suffix < 1000; suffix++) {
    const tag = `-${suffix}`
    const candidateHandle = `${baseHandle.slice(0, Math.max(1, 32 - tag.length))}${tag}`
    if (BOT_HANDLE_RE.test(candidateHandle) && !existingHandles.has(candidateHandle)) {
      const nameTag = ` (${suffix})`
      const candidateName = `${baseName.slice(0, Math.max(1, BOT_NAME_CHARS - nameTag.length))}${nameTag}`
      return { name: candidateName, handle: candidateHandle }
    }
  }
  return { name: baseName, handle: `bot-${Date.now().toString(36)}` }
}

interface RawImportFile {
  path: string
  bytes: Uint8Array
}

/**
 * Pure bounded ZIP reader (Store method 0 and Deflate method 8) for offline Kettu Bot `.zip`
 * exports. Rejects symlinks, path traversal, zip bombs, and corrupt central directories.
 */
function parseBoundedZip(raw: Uint8Array): {
  files: RawImportFile[]
  traversalRejectedCount: number
  skippedSymlinks: number
} {
  if (raw.byteLength < 22 || raw.byteLength > MAX_IMPORT_ZIP_BYTES) {
    throw new PreviewError('invalid_request')
  }
  const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength)
  // Locate End of Central Directory (EOCD) signature 0x06054b50 within last 64 KiB + 22 bytes.
  const minPos = Math.max(0, raw.byteLength - 65557)
  let eocdOffset = -1
  for (let pos = raw.byteLength - 22; pos >= minPos; pos--) {
    if (view.getUint32(pos, true) === 0x06054b50) {
      eocdOffset = pos
      break
    }
  }
  if (eocdOffset < 0) throw new PreviewError('invalid_request')

  const totalEntries = view.getUint16(eocdOffset + 10, true)
  const cdSize = view.getUint32(eocdOffset + 12, true)
  const cdOffset = view.getUint32(eocdOffset + 16, true)
  if (
    totalEntries === 0 ||
    totalEntries > MAX_IMPORT_ENTRIES * 2 ||
    cdOffset + cdSize > eocdOffset
  ) {
    throw new PreviewError('invalid_request')
  }

  const files: RawImportFile[] = []
  let traversalRejectedCount = 0
  let skippedSymlinks = 0
  let totalUncompressed = 0
  let cursor = cdOffset
  const decoder = new TextDecoder('utf-8', { fatal: false })

  for (let i = 0; i < totalEntries; i++) {
    if (cursor + 46 > cdOffset + cdSize) throw new PreviewError('invalid_request')
    if (view.getUint32(cursor, true) !== 0x02014b50) throw new PreviewError('invalid_request')
    const versionMadeBy = view.getUint16(cursor + 4, true)
    const method = view.getUint16(cursor + 10, true)
    const compressedSize = view.getUint32(cursor + 20, true)
    const uncompressedSize = view.getUint32(cursor + 24, true)
    const nameLen = view.getUint16(cursor + 28, true)
    const extraLen = view.getUint16(cursor + 30, true)
    const commentLen = view.getUint16(cursor + 32, true)
    const extAttrs = view.getUint32(cursor + 38, true)
    const localHeaderOffset = view.getUint32(cursor + 42, true)

    const nameStart = cursor + 46
    const nameEnd = nameStart + nameLen
    const nextCursor = nameEnd + extraLen + commentLen
    if (nextCursor > cdOffset + cdSize) throw new PreviewError('invalid_request')
    cursor = nextCursor

    const entryName = decoder.decode(raw.subarray(nameStart, nameEnd))
    // Unix symlink check: (extAttrs >>> 16) & 0o170000 === 0o120000
    const unixType = ((extAttrs >>> 16) & 0o170000) >>> 0
    if (versionMadeBy >> 8 === 3 && unixType === 0o120000) {
      skippedSymlinks++
      continue
    }
    if (entryName.endsWith('/')) continue

    const normalized = normalizeImportEntryPath(entryName)
    if (!normalized) {
      traversalRejectedCount++
      continue
    }
    if (uncompressedSize > MAX_IMPORT_ENTRY_BYTES) {
      throw new PreviewError('invalid_request')
    }
    if (localHeaderOffset + 30 > raw.byteLength) throw new PreviewError('invalid_request')
    if (view.getUint32(localHeaderOffset, true) !== 0x04034b50) {
      throw new PreviewError('invalid_request')
    }
    const localNameLen = view.getUint16(localHeaderOffset + 26, true)
    const localExtraLen = view.getUint16(localHeaderOffset + 28, true)
    const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen
    const dataEnd = dataStart + compressedSize
    if (dataEnd > raw.byteLength) throw new PreviewError('invalid_request')

    const compressed = raw.subarray(dataStart, dataEnd)
    let uncompressed: Uint8Array
    if (method === 0) {
      uncompressed = compressed.slice()
    } else if (method === 8) {
      let inflated: Buffer
      try {
        inflated = inflateRawSync(compressed, { maxOutputLength: MAX_IMPORT_ENTRY_BYTES })
      } catch {
        throw new PreviewError('invalid_request')
      }
      uncompressed = new Uint8Array(inflated.buffer, inflated.byteOffset, inflated.byteLength)
    } else {
      throw new PreviewError('invalid_request')
    }
    if (uncompressed.byteLength > MAX_IMPORT_ENTRY_BYTES) {
      throw new PreviewError('invalid_request')
    }
    totalUncompressed += uncompressed.byteLength
    if (totalUncompressed > MAX_IMPORT_UNCOMPRESSED_BYTES) {
      throw new PreviewError('invalid_request')
    }
    files.push({ path: normalized, bytes: uncompressed })
    if (files.length >= MAX_IMPORT_ENTRIES) break
  }

  return { files, traversalRejectedCount, skippedSymlinks }
}

function normalizeImportEntryPath(rawPath: string): string | null {
  if (!rawPath || rawPath.length > MAX_PATH_CHARS || hasControlOrSurrogate(rawPath)) return null
  if (rawPath.includes('\\') || rawPath.startsWith('/') || /^[a-zA-Z]:/.test(rawPath)) return null
  const segments = rawPath.split('/')
  for (const seg of segments) {
    if (!seg || seg === '.' || seg === '..') return null
  }
  return segments.join('/')
}

function parseMemoryMarkdown(filePath: string, text: string): ParsedMemoryImport {
  const stem = (filePath.split('/').pop() ?? filePath).replace(/\.md$/i, '')
  let title = cleanSingleLine(stem.replace(/[-_]+/g, ' '), MEMORY_TITLE_CHARS) || 'Memory'
  let description = ''
  let body = text.trim()

  // Parse simple YAML frontmatter if present (from Kettu's own memory export format).
  const fmMatch = /^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$/.exec(text)
  if (fmMatch) {
    const header = fmMatch[1] ?? ''
    body = (fmMatch[2] ?? '').trim()
    for (const line of header.split(/\r?\n/)) {
      const m = /^([a-zA-Z0-9_-]+)\s*:\s*(.*)$/.exec(line.trim())
      if (!m) continue
      const key = m[1]!.toLowerCase()
      const val = m[2]!.trim().replace(/^["']|["']$/g, '')
      if (key === 'title' && val) title = cleanSingleLine(val, MEMORY_TITLE_CHARS)
      if (key === 'description' && val) {
        description = cleanSingleLine(val, MEMORY_DESCRIPTION_CHARS)
      }
    }
  } else {
    const heading = /^#\s+(.+)$/m.exec(body)
    if (heading?.[1]) {
      title = cleanSingleLine(heading[1], MEMORY_TITLE_CHARS) || title
    }
  }

  if (!description) {
    const firstLine = body
      .split(/\r?\n/)
      .map((l) => l.replace(/^#+\s*/, '').trim())
      .find((l) => l.length > 0)
    description = cleanSingleLine(firstLine ?? title, MEMORY_DESCRIPTION_CHARS)
  }

  return {
    title,
    description,
    body: cleanMultiline(body, MEMORY_BODY_CHARS),
  }
}

export class BotSpaceService {
  private readonly now: () => number
  private readonly stagedImports = new Map<string, StagedImport>()
  private readonly stagedPlans = new Map<string, StagedMigrationPlan>()
  private activeScanId: string | null = null
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    options: BotSpaceServiceOptions = {},
  ) {
    this.now = options.now ?? (() => Date.now())
  }

  private pruneStagedImports(): void {
    const current = this.now()
    for (const [key, item] of this.stagedImports) {
      if (item.expiresAt <= current) this.stagedImports.delete(key)
    }
    while (this.stagedImports.size >= MAX_IMPORT_PREVIEWS) {
      const oldest = this.stagedImports.keys().next().value
      if (!oldest) break
      this.stagedImports.delete(oldest)
    }
    for (const [key, item] of this.stagedPlans) {
      if (item.expiresAt <= current) this.stagedPlans.delete(key)
    }
    while (this.stagedPlans.size >= MAX_IMPORT_PREVIEWS) {
      const oldest = this.stagedPlans.keys().next().value
      if (!oldest) break
      this.stagedPlans.delete(oldest)
    }
  }

  private async ensureBot(botId: string): Promise<BotView> {
    let bot: BotView
    try {
      bot = await this.ctx.port.request('bots.get', { botId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'not_found'))
    }
    if (!bot || bot.id !== botId) throw new PreviewError('not_found')
    return bot
  }

  private async loadBotRequests(botId: string): Promise<{
    bot: BotView
    bots: BotView[]
    requests: BotRequest[]
  }> {
    let listed: { bots: BotView[]; requests: BotRequest[] }
    try {
      listed = await this.ctx.port.request('bots.list', undefined)
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const bots = Array.isArray(listed?.bots) ? listed.bots : []
    const bot = bots.find((b) => b.id === botId)
    if (!bot) throw new PreviewError('not_found')
    const allRequests = Array.isArray(listed?.requests) ? listed.requests : []
    return {
      bot,
      bots,
      requests: allRequests.filter((r) => r.botId === botId),
    }
  }

  private async ensureOwnedRequests(
    botId: string,
    requestIds: readonly string[],
  ): Promise<BotRequest[]> {
    const { requests } = await this.loadBotRequests(botId)
    const byId = new Map(requests.map((r) => [r.id, r]))
    const matched: BotRequest[] = []
    for (const reqId of requestIds) {
      const found = byId.get(reqId)
      if (!found) throw new PreviewError('not_found')
      matched.push(found)
    }
    return matched
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || typeof data.action !== 'string' || !data.action.startsWith('space.')) {
      throw new PreviewError('invalid_request')
    }
    const action = data.action
    assertAllowedKeys(data, action)

    switch (action) {
      case 'space.list':
        return this.handleSpaceList(safeId(data.botId))
      case 'space.folderList':
        return this.handleFolderList(safeId(data.botId), parseRelativePath(data.path))
      case 'space.read':
        return this.handleSpaceRead(safeId(data.botId), parseRelativePath(data.path))
      case 'space.add':
        return this.handleSpaceAdd(
          safeId(data.botId),
          parseFileName(data.name),
          decodeBase64Strict(data.base64, MAX_SPACE_IPC_BYTES),
        )
      case 'space.clean': {
        const relPath = parseOptionalRelativePath(data.path)
        // Deleting a single workspace file/folder runs directly (matching upstream
        // `BotSpaceSection`), while clearing the entire workspace requires explicit confirmation.
        if (!relPath && data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleSpaceClean(safeId(data.botId), relPath)
      }
      case 'space.reveal':
        return this.handleSpaceReveal(safeId(data.botId), parseOptionalRelativePath(data.path))
      case 'space.memoryProposals':
        return this.handleMemoryProposals(safeId(data.botId))
      case 'space.answerMemoryProposal':
        return this.handleAnswerMemoryProposal(data)
      case 'space.memoryList':
        return this.handleMemoryList(data)
      case 'space.memoryGet':
        return this.handleMemoryGet(data)
      case 'space.memorySave':
        return this.handleMemorySave(data)
      case 'space.memoryRemove': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleMemoryRemove(data)
      }
      case 'space.listTasks':
        return this.handleListTasks(safeId(data.botId))
      case 'space.deliveryAction':
        return this.handleDeliveryAction(data)
      case 'space.retryPending':
        return this.handleRetryPending(safeId(data.botId), safeId(data.requestId))
      case 'space.moveToFront':
        return this.handleMoveToFront(safeId(data.botId), safeId(data.requestId))
      case 'space.moveRequest':
        return this.handleMoveRequest(data)
      case 'space.archiveDone':
        return this.handleArchiveDone(safeId(data.botId))
      case 'space.archiveRequests':
        return this.handleArchiveRequests(safeId(data.botId), parseRequestIds(data.requestIds))
      case 'space.unarchiveRequests':
        return this.handleUnarchiveRequests(safeId(data.botId), parseRequestIds(data.requestIds))
      case 'space.cleanupRequests':
        return this.handleCleanupRequests(
          safeId(data.botId),
          parseRequestIds(data.requestIds),
          data.confirmed === true,
        )
      case 'space.deleteRequests': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleDeleteRequests(safeId(data.botId), parseRequestIds(data.requestIds))
      }
      case 'space.copyAsMySession': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleCopyAsMySession(safeId(data.botId), safeId(data.requestId))
      }
      case 'space.detachSession':
        return this.handleDetachSession(safeId(data.botId), safeId(data.requestId))
      case 'space.handoff':
        return this.handleHandoff(id, data)
      case 'space.exportBot':
        return this.handleExportBot(safeId(data.botId))
      case 'space.listTargets':
        return this.handleListTargets(safeId(data.botId), data.force === true)
      case 'space.moveHome': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleMoveHome(safeId(data.botId), safeId(data.hostId))
      }
      case 'space.inspectImport':
        return this.handleInspectImport(data)
      case 'space.applyImport': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleApplyImport(data)
      }
      case 'space.migrationDetect':
        return this.handleMigrationDetect()
      case 'space.migrationScan':
        return this.handleMigrationScan(data)
      case 'space.migrationCancelScan':
        return this.handleMigrationCancelScan()
      case 'space.migrationApply': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        return this.handleMigrationApply(data)
      }
      case 'space.deleteBot': {
        if (data.confirmed !== true) throw new PreviewError('operation_restricted')
        const keepSessions =
          data.keepSessions === undefined
            ? true
            : typeof data.keepSessions === 'boolean'
              ? data.keepSessions
              : null
        if (keepSessions === null) throw new PreviewError('invalid_request')
        return this.handleDeleteBot(safeId(data.botId), keepSessions)
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }

  private async handleSpaceList(botId: string): Promise<WireSpaceList> {
    await this.ensureBot(botId)
    let list: BotSpaceList
    try {
      list = await this.ctx.port.request('bots.spaceList', { botId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return {
      action: 'space.list',
      botId,
      totalBytes: nonNegInt(list?.totalBytes),
      notes: projectSpaceEntries(list?.notes),
      inbox: projectSpaceEntries(list?.inbox),
      temp: projectSpaceEntries(list?.temp),
      canReveal: true,
    }
  }

  private async handleFolderList(botId: string, relPath: string): Promise<WireFolderList> {
    await this.ensureBot(botId)
    let list: BotWorkspaceList
    try {
      list = await this.ctx.port.request('bots.workspaceList', { botId, path: relPath })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const currentPath =
      typeof list?.currentPath === 'string' && list.currentPath.trim()
        ? list.currentPath.replace(/\\/g, '/').trim()
        : relPath
    return {
      action: 'space.folderList',
      botId,
      currentPath,
      parentPath: botSpaceFolderParent(currentPath),
      breadcrumbs: botSpaceBreadcrumbs(currentPath),
      totalBytes: nonNegInt(list?.totalBytes),
      entries: projectSpaceEntries(list?.entries),
    }
  }

  private async handleSpaceRead(botId: string, relPath: string): Promise<WireSpaceFileContent> {
    await this.ensureBot(botId)
    let res: BotWorkspaceFileContent
    try {
      res = await this.ctx.port.request('bots.workspaceRead', { botId, path: relPath })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const mediaRec = isRecord(res?.media)
      ? res.media
      : isRecord((res as unknown as Record<string, unknown>)?.mediaFile)
        ? ((res as unknown as Record<string, unknown>).mediaFile as Record<string, unknown>)
        : null
    const rawMediaKind = mediaRec?.kind
    const mediaKind =
      rawMediaKind === 'image' ||
      rawMediaKind === 'video' ||
      rawMediaKind === 'audio' ||
      rawMediaKind === 'document'
        ? rawMediaKind
        : null
    const rawMime = typeof mediaRec?.mimeType === 'string' ? mediaRec.mimeType.trim() : null
    const mediaMimeType =
      rawMime && /^[a-z0-9.+-]+\/[a-z0-9.+-]+$/i.test(rawMime) && rawMime.length <= 80
        ? rawMime.toLowerCase()
        : null

    let imageDataUrl: string | null = null
    let mediaTooLarge = false
    if (
      res?.binary === true &&
      mediaKind === 'image' &&
      mediaMimeType !== null &&
      INLINE_IMAGE_MIMES.has(mediaMimeType)
    ) {
      const size = nonNegInt(res?.size)
      if (size > MAX_INLINE_IMAGE_BYTES || mediaRec?.tooLarge === true) {
        mediaTooLarge = true
      } else if (typeof res?.workspacePath === 'string' && res.workspacePath.trim()) {
        const loaded = await this.loadWorkspaceImageBytes(res.workspacePath, relPath, mediaMimeType)
        if (loaded.kind === 'ok') {
          imageDataUrl = `data:${mediaMimeType};base64,${loaded.bytes.toString('base64')}`
        } else if (loaded.kind === 'too_large') {
          mediaTooLarge = true
        }
      }
    }

    return {
      action: 'space.read',
      botId,
      path: relPath,
      content: res?.binary ? '' : cleanMultiline(res?.content ?? '', 512 * 1024),
      truncated: res?.truncated === true,
      size: nonNegInt(res?.size),
      binary: res?.binary === true,
      mediaKind,
      mediaMimeType,
      imageDataUrl,
      mediaTooLarge,
    }
  }

  private async loadWorkspaceImageBytes(
    workspacePath: string,
    relPath: string,
    expectedMime: string,
  ): Promise<{ kind: 'ok'; bytes: Buffer } | { kind: 'too_large' } | { kind: 'unavailable' }> {
    // 1. Try local filesystem read strictly contained within the resolved workspace root.
    try {
      const realRoot = await realpath(workspacePath)
      const candidate = path.resolve(realRoot, relPath)
      const realTarget = await realpath(candidate)
      const inside =
        process.platform === 'win32'
          ? realTarget.toLowerCase().startsWith((realRoot + path.sep).toLowerCase())
          : realTarget.startsWith(realRoot + path.sep)
      if (inside) {
        const info = await stat(realTarget)
        if (info.isFile()) {
          if (info.size > MAX_INLINE_IMAGE_BYTES) return { kind: 'too_large' }
          if (info.size > 0) {
            const bytes = await readFile(realTarget)
            if (
              bytes.byteLength <= MAX_INLINE_IMAGE_BYTES &&
              sniffImageMime(bytes) === expectedMime
            ) {
              return { kind: 'ok', bytes }
            }
          }
          return { kind: 'unavailable' }
        }
      }
    } catch {
      // Remote workspace path or inaccessible locally; fall through to chunked `media.read`.
    }

    // 2. Fallback for remote paired hosts that serve media via `media.read`.
    try {
      const request = this.ctx.port.request as (method: string, body: unknown) => Promise<unknown>
      const chunks: Buffer[] = []
      let offset = 0
      let totalSize: number | null = null
      const maxParts = Math.ceil(MAX_INLINE_IMAGE_BYTES / REMOTE_MEDIA_PART_BYTES) + 2
      for (let part = 0; part < maxParts; part++) {
        if (this.closing) return { kind: 'unavailable' }
        const remaining =
          totalSize === null
            ? Math.min(REMOTE_MEDIA_PART_BYTES, MAX_INLINE_IMAGE_BYTES)
            : Math.min(REMOTE_MEDIA_PART_BYTES, totalSize - offset)
        if (remaining <= 0) break
        const raw = await request('media.read', {
          projectPath: workspacePath,
          path: relPath,
          offset,
          length: remaining,
        })
        if (!isRecord(raw) || raw.kind !== 'granted' || !isRecord(raw.media)) {
          return { kind: 'unavailable' }
        }
        const reportedSize = nonNegInt(raw.media.size)
        if (reportedSize > MAX_INLINE_IMAGE_BYTES) return { kind: 'too_large' }
        if (typeof raw.data !== 'string' || !raw.data) break
        const buf = Buffer.from(raw.data, 'base64')
        if (buf.byteLength === 0) break
        chunks.push(buf)
        offset += buf.byteLength
        totalSize = reportedSize
        if (offset > MAX_INLINE_IMAGE_BYTES) return { kind: 'too_large' }
        if (raw.eof === true || (totalSize > 0 && offset >= totalSize)) break
      }
      if (chunks.length === 0) return { kind: 'unavailable' }
      const joined = Buffer.concat(chunks)
      if (joined.byteLength > MAX_INLINE_IMAGE_BYTES) return { kind: 'too_large' }
      if (sniffImageMime(joined) !== expectedMime) return { kind: 'unavailable' }
      return { kind: 'ok', bytes: joined }
    } catch {
      return { kind: 'unavailable' }
    }
  }

  private async handleSpaceAdd(
    botId: string,
    name: string,
    bytes: Uint8Array,
  ): Promise<{ action: 'space.add'; botId: string; entry: WireSpaceEntry }> {
    await this.ensureBot(botId)
    const buffer = bytes.buffer.slice(
      bytes.byteOffset,
      bytes.byteOffset + bytes.byteLength,
    ) as ArrayBuffer
    let entry: BotWorkspaceEntry
    try {
      entry = await this.ctx.port.request('bots.spaceAdd', { botId, name, bytes: buffer })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const projected = projectSpaceEntry(entry)
    if (!projected) throw new PreviewError('request_failed')
    return { action: 'space.add', botId, entry: projected }
  }

  private async handleSpaceClean(
    botId: string,
    relPath: string | undefined,
  ): Promise<{ action: 'space.clean'; botId: string; path: string | null; removed: number }> {
    await this.ensureBot(botId)
    let res: { removed: number }
    try {
      res = await this.ctx.port.request('bots.workspaceClean', {
        botId,
        ...(relPath ? { path: relPath } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'cleanup_failed'))
    }
    return {
      action: 'space.clean',
      botId,
      path: relPath ?? null,
      removed: nonNegInt(res?.removed),
    }
  }

  private async handleSpaceReveal(
    botId: string,
    relPath: string | undefined,
  ): Promise<{ action: 'space.reveal'; botId: string; path: string | null; ok: boolean }> {
    await this.ensureBot(botId)
    let res: { ok: boolean }
    try {
      res = await this.ctx.port.request('bots.workspaceReveal', {
        botId,
        ...(relPath ? { path: relPath } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return {
      action: 'space.reveal',
      botId,
      path: relPath ?? null,
      ok: res?.ok === true,
    }
  }

  private async handleMemoryProposals(
    botId: string,
  ): Promise<{ action: 'space.memoryProposals'; botId: string; proposals: WireMemoryProposal[] }> {
    await this.ensureBot(botId)
    let proposals: BotMemoryProposal[]
    try {
      proposals = await this.ctx.port.request('bots.memoryProposals', { botId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return {
      action: 'space.memoryProposals',
      botId,
      proposals: projectProposals(proposals),
    }
  }

  private async handleAnswerMemoryProposal(data: Record<string, unknown>): Promise<{
    action: 'space.answerMemoryProposal'
    botId: string
    sessionId: string
    entryId: string
    decision: MemoryDecision
    proposals: WireMemoryProposal[]
  }> {
    const botId = safeId(data.botId)
    const sessionId = safeId(data.sessionId)
    const entryId = safeId(data.entryId)
    const decision = data.decision
    if (decision !== 'remember' && decision !== 'skip') {
      throw new PreviewError('invalid_request')
    }
    await this.ensureBot(botId)
    try {
      await this.ctx.port.request('bots.answerMemoryProposal', {
        botId,
        sessionId,
        entryId,
        decision,
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const remaining = await this.ctx.port
      .request('bots.memoryProposals', { botId })
      .catch(() => [] as BotMemoryProposal[])
    return {
      action: 'space.answerMemoryProposal',
      botId,
      sessionId,
      entryId,
      decision,
      proposals: projectProposals(remaining),
    }
  }

  private async readBotMemoryLayer(): Promise<{
    enabled: boolean
    layer: WireBotMemoryLayerStatus
  }> {
    try {
      const overview: MemoryOverview = await this.ctx.port.request('memory.overview', undefined)
      const enabled =
        typeof overview?.botEnabled === 'boolean'
          ? overview.botEnabled
          : overview?.enabled !== false
      const layer = projectBotMemoryLayerStatus(overview?.layers?.bot, overview?.availableBackends)
      return { enabled, layer }
    } catch {
      // Older host without `memory.overview` or bot layer metadata: default to built-in ready.
      return {
        enabled: true,
        layer: projectBotMemoryLayerStatus(undefined, undefined),
      }
    }
  }

  private async handleMemoryList(data: Record<string, unknown>): Promise<WireBotMemoryList> {
    const botId = safeId(data.botId)
    await this.ensureBot(botId)
    const rawQuery = data.query === undefined ? '' : data.query
    if (
      typeof rawQuery !== 'string' ||
      rawQuery.length > MAX_MEMORY_QUERY_CHARS ||
      hasControlOrSurrogate(rawQuery)
    ) {
      throw new PreviewError('invalid_request')
    }
    const query = rawQuery.trim()
    const offset =
      data.offset === undefined
        ? 0
        : typeof data.offset === 'number' && Number.isInteger(data.offset) && data.offset >= 0
          ? Math.min(data.offset, 10_000)
          : -1
    const limit =
      data.limit === undefined
        ? DEFAULT_MEMORY_PAGE_LIMIT
        : typeof data.limit === 'number' &&
            Number.isInteger(data.limit) &&
            data.limit >= 1 &&
            data.limit <= MAX_MEMORY_PAGE_LIMIT
          ? data.limit
          : -1
    if (offset < 0 || limit < 1) throw new PreviewError('invalid_request')

    const { enabled, layer } = await this.readBotMemoryLayer()
    const scope = { layer: 'bot' as const, botId }

    try {
      const raw = await this.ctx.port.request('memory.query', {
        scope,
        ...(query ? { query } : {}),
        offset,
        limit,
      })
      if (isRecord(raw) && Array.isArray(raw.items) && typeof raw.hasMore === 'boolean') {
        const items: WireBotMemoryEntry[] = []
        const seen = new Set<string>()
        for (const row of raw.items.slice(0, limit)) {
          const entry = projectMemoryEntry(row)
          if (!entry || seen.has(entry.id)) continue
          seen.add(entry.id)
          items.push(entry)
        }
        const total =
          typeof raw.total === 'number' && Number.isInteger(raw.total) && raw.total >= 0
            ? raw.total
            : undefined
        const mode = raw.mode === 'keyword' || raw.mode === 'semantic' ? raw.mode : undefined
        return {
          action: 'space.memoryList',
          botId,
          enabled,
          layer,
          items,
          hasMore: raw.hasMore,
          ...(total !== undefined ? { total } : {}),
          ...(mode !== undefined ? { mode } : {}),
        }
      }
    } catch {
      // Fallback to `memory.list` on hosts that do not support `memory.query`.
    }

    let rows: MemoryEntry[]
    try {
      rows = await this.ctx.port.request('memory.list', { scope })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const needle = query.toLowerCase()
    const all: WireBotMemoryEntry[] = []
    const seen = new Set<string>()
    for (const row of Array.isArray(rows) ? rows : []) {
      const entry = projectMemoryEntry(row)
      if (!entry || seen.has(entry.id)) continue
      seen.add(entry.id)
      if (
        needle &&
        ![entry.title, entry.description, entry.body].some((part) =>
          part.toLowerCase().includes(needle),
        )
      ) {
        continue
      }
      all.push(entry)
    }
    all.sort((a, b) => b.updatedAt - a.updatedAt)
    return {
      action: 'space.memoryList',
      botId,
      enabled,
      layer,
      items: all.slice(offset, offset + limit),
      hasMore: all.length > offset + limit,
      total: all.length,
      mode: 'keyword',
    }
  }

  private async handleMemoryGet(
    data: Record<string, unknown>,
  ): Promise<{ action: 'space.memoryGet'; botId: string; entry: WireBotMemoryEntry | null }> {
    const botId = safeId(data.botId)
    if (!isMemoryEntryId(data.id)) throw new PreviewError('invalid_request')
    await this.ensureBot(botId)
    let raw: MemoryEntry | null
    try {
      raw = await this.ctx.port.request('memory.get', {
        scope: { layer: 'bot', botId },
        id: data.id,
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const entry = raw === null ? null : projectMemoryEntry(raw)
    if (raw !== null && entry === null) throw new PreviewError('request_failed')
    return { action: 'space.memoryGet', botId, entry }
  }

  private async verifyMutableBotMemory(
    botId: string,
    id: string,
    expectedUpdatedAt: number | undefined,
  ): Promise<void> {
    let existing: MemoryEntry | null
    try {
      existing = await this.ctx.port.request('memory.get', {
        scope: { layer: 'bot', botId },
        id,
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    if (!existing) throw new PreviewError('not_found')
    if (existing.readOnly === true) throw new PreviewError('operation_restricted')
    if (expectedUpdatedAt !== undefined && nonNegInt(existing.updatedAt) !== expectedUpdatedAt) {
      throw new PreviewError('conflict')
    }
  }

  private async handleMemorySave(data: Record<string, unknown>): Promise<{
    action: 'space.memorySave'
    botId: string
    created: boolean
    entry: WireBotMemoryEntry
  }> {
    const botId = safeId(data.botId)
    const id = data.id === null || data.id === undefined ? null : data.id
    if (id !== null && !isMemoryEntryId(id)) throw new PreviewError('invalid_request')
    if (typeof data.title !== 'string' || hasControlOrSurrogate(data.title)) {
      throw new PreviewError('invalid_request')
    }
    if (
      data.description !== undefined &&
      (typeof data.description !== 'string' || hasControlOrSurrogate(data.description))
    ) {
      throw new PreviewError('invalid_request')
    }
    if (typeof data.body !== 'string' || hasMultilineForbidden(data.body)) {
      throw new PreviewError('invalid_request')
    }
    const title = data.title.trim()
    const description = (data.description ?? '').trim()
    const body = data.body.replace(/\r\n?/g, '\n').trim()
    if (!title || !body) throw new PreviewError('empty_text')
    if (
      title.length > MEMORY_TITLE_CHARS ||
      description.length > MEMORY_DESCRIPTION_CHARS ||
      body.length > MEMORY_BODY_CHARS
    ) {
      throw new PreviewError('text_too_long')
    }
    const expectedUpdatedAt =
      data.expectedUpdatedAt === undefined
        ? undefined
        : typeof data.expectedUpdatedAt === 'number' &&
            Number.isSafeInteger(data.expectedUpdatedAt) &&
            data.expectedUpdatedAt >= 0
          ? data.expectedUpdatedAt
          : -1
    if (expectedUpdatedAt !== undefined && expectedUpdatedAt < 0) {
      throw new PreviewError('invalid_request')
    }

    await this.ensureBot(botId)
    if (id !== null) {
      await this.verifyMutableBotMemory(botId, id, expectedUpdatedAt)
    }

    let saved: MemoryEntry
    try {
      saved = await this.ctx.port.request('memory.save', {
        scope: { layer: 'bot', botId },
        id,
        draft: { title, description, body },
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const entry = projectMemoryEntry(saved)
    if (!entry) throw new PreviewError('request_failed')
    return {
      action: 'space.memorySave',
      botId,
      created: id === null,
      entry,
    }
  }

  private async handleMemoryRemove(
    data: Record<string, unknown>,
  ): Promise<{ action: 'space.memoryRemove'; botId: string; id: string }> {
    const botId = safeId(data.botId)
    if (!isMemoryEntryId(data.id)) throw new PreviewError('invalid_request')
    const expectedUpdatedAt =
      data.expectedUpdatedAt === undefined
        ? undefined
        : typeof data.expectedUpdatedAt === 'number' &&
            Number.isSafeInteger(data.expectedUpdatedAt) &&
            data.expectedUpdatedAt >= 0
          ? data.expectedUpdatedAt
          : -1
    if (expectedUpdatedAt !== undefined && expectedUpdatedAt < 0) {
      throw new PreviewError('invalid_request')
    }
    await this.ensureBot(botId)
    await this.verifyMutableBotMemory(botId, data.id, expectedUpdatedAt)
    try {
      await this.ctx.port.request('memory.remove', {
        scope: { layer: 'bot', botId },
        id: data.id,
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return { action: 'space.memoryRemove', botId, id: data.id }
  }

  private async handleListTasks(botId: string): Promise<{
    action: 'space.listTasks'
    botId: string
    requests: WireRichBotRequest[]
    handoffs: WireBotHandoff[]
    targets: WireHostTarget[]
    otherBots: WireOtherBot[]
    busyWork: boolean
  }> {
    const { bot, bots, requests } = await this.loadBotRequests(botId)
    const targetRes = await this.ctx.port
      .request('bots.listTargets', { botId })
      .catch(() => ({ targets: [] as BotHostTarget[] }))
    const botNames = new Map<string, string>()
    for (const b of bots) {
      botNames.set(b.id, cleanSingleLine(b.name, BOT_NAME_CHARS) || b.id)
    }
    const projectedRequests: WireRichBotRequest[] = []
    for (const req of requests) {
      const p = projectRichRequest(req)
      if (p) projectedRequests.push(p)
      if (projectedRequests.length >= MAX_LIST_REQUESTS) break
    }
    projectedRequests.sort((a, b) => b.updatedAt - a.updatedAt)
    const otherBots: WireOtherBot[] = []
    for (const b of bots) {
      if (b.id === botId) continue
      otherBots.push({
        id: b.id,
        name: cleanSingleLine(b.name, BOT_NAME_CHARS) || b.id,
        handle: cleanSingleLine(b.handle, 32),
        paused: b.paused === true,
      })
      if (otherBots.length >= MAX_OTHER_BOTS) break
    }
    const busyWork = requests.some((r) => !BOT_TERMINAL_STATUSES.has(r.status))
    return {
      action: 'space.listTasks',
      botId,
      requests: projectedRequests,
      handoffs: projectHandoffs(bot.handoffs, botNames),
      targets: projectTargets(targetRes?.targets),
      otherBots,
      busyWork,
    }
  }

  private async handleDeliveryAction(data: Record<string, unknown>): Promise<{
    action: 'space.deliveryAction'
    botId: string
    request: WireRichBotRequest
  }> {
    const botId = safeId(data.botId)
    const requestId = safeId(data.requestId)
    const deliveryAction = data.deliveryAction
    if (!isBotDeliveryAction(deliveryAction)) throw new PreviewError('invalid_request')
    await this.ensureOwnedRequests(botId, [requestId])
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.deliveryAction', {
        requestId,
        action: deliveryAction as BotDeliveryAction,
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const projected = projectRichRequest(updated)
    if (!projected) throw new PreviewError('request_failed')
    return { action: 'space.deliveryAction', botId, request: projected }
  }

  private async handleRetryPending(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'space.retryPending'; botId: string; request: WireRichBotRequest }> {
    await this.ensureOwnedRequests(botId, [requestId])
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.retryPending', { requestId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'retry_failed'))
    }
    const projected = projectRichRequest(updated)
    if (!projected) throw new PreviewError('retry_failed')
    return { action: 'space.retryPending', botId, request: projected }
  }

  private async handleMoveToFront(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'space.moveToFront'; botId: string; request: WireRichBotRequest }> {
    await this.ensureOwnedRequests(botId, [requestId])
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.moveToFront', { requestId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const projected = projectRichRequest(updated)
    if (!projected) throw new PreviewError('request_failed')
    return { action: 'space.moveToFront', botId, request: projected }
  }

  private async handleMoveRequest(data: Record<string, unknown>): Promise<{
    action: 'space.moveRequest'
    botId: string
    request: WireRichBotRequest
  }> {
    const botId = safeId(data.botId)
    const requestId = safeId(data.requestId)
    const hostId = data.hostId === null ? null : safeId(data.hostId)
    await this.ensureOwnedRequests(botId, [requestId])
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.moveRequest', { requestId, hostId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const projected = projectRichRequest(updated)
    if (!projected) throw new PreviewError('request_failed')
    return { action: 'space.moveRequest', botId, request: projected }
  }

  private async handleArchiveDone(
    botId: string,
  ): Promise<{ action: 'space.archiveDone'; botId: string; archived: number }> {
    await this.ensureBot(botId)
    let res: { archived: number }
    try {
      res = await this.ctx.port.request('bots.archiveDone', { botId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return { action: 'space.archiveDone', botId, archived: nonNegInt(res?.archived) }
  }

  private async handleArchiveRequests(
    botId: string,
    requestIds: string[],
  ): Promise<{ action: 'space.archiveRequests'; botId: string; requests: WireRichBotRequest[] }> {
    await this.ensureOwnedRequests(botId, requestIds)
    let res: { requests: BotRequest[] }
    try {
      res = await this.ctx.port.request('bots.archiveRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const projected = (res?.requests ?? [])
      .map(projectRichRequest)
      .filter((r): r is WireRichBotRequest => r !== null)
    return { action: 'space.archiveRequests', botId, requests: projected }
  }

  private async handleUnarchiveRequests(
    botId: string,
    requestIds: string[],
  ): Promise<{
    action: 'space.unarchiveRequests'
    botId: string
    requests: WireRichBotRequest[]
  }> {
    await this.ensureOwnedRequests(botId, requestIds)
    let res: { requests: BotRequest[] }
    try {
      res = await this.ctx.port.request('bots.unarchiveRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const projected = (res?.requests ?? [])
      .map(projectRichRequest)
      .filter((r): r is WireRichBotRequest => r !== null)
    return { action: 'space.unarchiveRequests', botId, requests: projected }
  }

  private async handleCleanupRequests(
    botId: string,
    requestIds: string[],
    confirmed: boolean,
  ): Promise<{ action: 'space.cleanupRequests'; botId: string; requests: WireRichBotRequest[] }> {
    const owned = await this.ensureOwnedRequests(botId, requestIds)
    if (owned.some(needsCleanupConfirm) && !confirmed) {
      throw new PreviewError('operation_restricted')
    }
    let res: { requests: BotRequest[] }
    try {
      res = await this.ctx.port.request('bots.cleanupRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'cleanup_failed'))
    }
    const projected = (res?.requests ?? [])
      .map(projectRichRequest)
      .filter((r): r is WireRichBotRequest => r !== null)
    return { action: 'space.cleanupRequests', botId, requests: projected }
  }

  private async handleDeleteRequests(
    botId: string,
    requestIds: string[],
  ): Promise<{
    action: 'space.deleteRequests'
    botId: string
    deletedRequestIds: string[]
    deletedSessionIds: string[]
  }> {
    await this.ensureOwnedRequests(botId, requestIds)
    let res: { deletedRequestIds: string[]; deletedSessionIds: string[] }
    try {
      res = await this.ctx.port.request('bots.deleteRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return {
      action: 'space.deleteRequests',
      botId,
      deletedRequestIds: (res?.deletedRequestIds ?? []).filter(
        (v): v is string => typeof v === 'string' && !hasControlOrSurrogate(v),
      ),
      deletedSessionIds: (res?.deletedSessionIds ?? []).filter(
        (v): v is string => typeof v === 'string' && !hasControlOrSurrogate(v),
      ),
    }
  }

  private async handleCopyAsMySession(
    botId: string,
    requestId: string,
  ): Promise<{
    action: 'space.copyAsMySession'
    botId: string
    requestId: string
    sessionId: string
    title: string
  }> {
    const [req] = await this.ensureOwnedRequests(botId, [requestId])
    if (!req?.sessionId) throw new PreviewError('not_found')
    let res: { session: SessionSummary; hostId: string | null }
    try {
      res = await this.ctx.port.request('bots.copyAsMySession', { sessionId: req.sessionId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    if (!res?.session?.id || hasControlOrSurrogate(res.session.id)) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'space.copyAsMySession',
      botId,
      requestId,
      sessionId: res.session.id,
      title: cleanSingleLine(res.session.title, 200) || 'Copied session',
    }
  }

  private async handleDetachSession(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'space.detachSession'; botId: string; requestId: string; ok: boolean }> {
    const [req] = await this.ensureOwnedRequests(botId, [requestId])
    if (!req?.sessionId) throw new PreviewError('not_found')
    let res: { ok: boolean }
    try {
      res = await this.ctx.port.request('bots.detachSession', { sessionId: req.sessionId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return { action: 'space.detachSession', botId, requestId, ok: res?.ok === true }
  }

  private async handleHandoff(
    rowId: number,
    data: Record<string, unknown>,
  ): Promise<{
    action: 'space.handoff'
    botId: string
    targetBotId: string
    botSessionId: string
    entryId: string
  }> {
    const botId = safeId(data.botId)
    const targetBotId = safeId(data.targetBotId)
    if (typeof data.text !== 'string') throw new PreviewError('missing_text')
    const text = cleanMultiline(data.text, BOT_HANDOFF_TEXT_LIMIT).trim()
    if (!text) throw new PreviewError('empty_text')
    if (data.text.length > BOT_HANDOFF_TEXT_LIMIT) throw new PreviewError('text_too_long')

    let contextSummary: string | undefined
    if (data.contextSummary !== undefined) {
      if (typeof data.contextSummary !== 'string') throw new PreviewError('invalid_request')
      const cleaned = cleanMultiline(data.contextSummary, MAX_CONTEXT_SUMMARY_CHARS).trim()
      if (cleaned) contextSummary = cleaned
    }

    const sourceBot = await this.ensureBot(botId)
    await this.ensureBot(targetBotId)

    const ownedChatSessions = new Set<string>()
    if (sourceBot.mainSessionId) ownedChatSessions.add(sourceBot.mainSessionId)
    for (const chat of botChats(sourceBot)) {
      if (!chat.archived && chat.kind !== 'channel' && chat.sessionId) {
        ownedChatSessions.add(chat.sessionId)
      }
    }

    let activeWindowSession: string | null = null
    try {
      const sid = this.ctx.session(rowId)
      if (typeof sid === 'string' && sid && !hasControlOrSurrogate(sid)) {
        activeWindowSession = sid
      }
    } catch {
      activeWindowSession = null
    }

    let sourceSessionId: string | null
    if (data.sourceSessionId !== undefined && data.sourceSessionId !== null) {
      const requested = safeId(data.sourceSessionId)
      const isOwned = ownedChatSessions.has(requested)
      const isActiveWindow = activeWindowSession === requested
      if (!isOwned && !isActiveWindow) throw new PreviewError('operation_restricted')
      sourceSessionId = requested
    } else if (botId === targetBotId) {
      // Handing off into this Bot requires a non-self source session (the active user session).
      sourceSessionId =
        activeWindowSession && !ownedChatSessions.has(activeWindowSession)
          ? activeWindowSession
          : null
    } else {
      // Handing off from this Bot to another Bot prefers this Bot's active chat session, then
      // falls back to the active user window session.
      sourceSessionId = sourceBot.mainSessionId ?? [...ownedChatSessions][0] ?? activeWindowSession
    }

    if (!sourceSessionId) throw new PreviewError('session_not_started')

    let res: { botSessionId: string; entryId: string }
    try {
      res = await this.ctx.port.request('bots.handoff', {
        botId: targetBotId,
        sessionId: sourceSessionId,
        text,
        ...(contextSummary ? { contextSummary } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    if (!res?.botSessionId || !res?.entryId) throw new PreviewError('request_failed')
    return {
      action: 'space.handoff',
      botId,
      targetBotId,
      botSessionId: res.botSessionId,
      entryId: res.entryId,
    }
  }

  private async handleExportBot(botId: string): Promise<
    | {
        action: 'space.exportBot'
        botId: string
        status: 'ready'
        fileName: string
        size: number
        base64: string
      }
    | {
        action: 'space.exportBot'
        botId: string
        status: 'too_large'
        fileName: string
        size: number
        maxBytes: number
      }
  > {
    await this.ensureBot(botId)
    let res: { fileName: string; bytes: ArrayBuffer }
    try {
      res = await this.ctx.port.request('bots.export', { botId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const rawBytes: unknown = res?.bytes
    const bytes =
      rawBytes instanceof ArrayBuffer
        ? new Uint8Array(rawBytes)
        : ArrayBuffer.isView(rawBytes)
          ? new Uint8Array(rawBytes.buffer, rawBytes.byteOffset, rawBytes.byteLength)
          : null
    if (!bytes || bytes.byteLength === 0) throw new PreviewError('request_failed')
    const fileName = sanitizeExportName(res.fileName)
    if (bytes.byteLength > MAX_EXPORT_IPC_BYTES) {
      return {
        action: 'space.exportBot',
        botId,
        status: 'too_large',
        fileName,
        size: bytes.byteLength,
        maxBytes: MAX_EXPORT_IPC_BYTES,
      }
    }
    return {
      action: 'space.exportBot',
      botId,
      status: 'ready',
      fileName,
      size: bytes.byteLength,
      base64: Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64'),
    }
  }

  private async handleListTargets(
    botId: string,
    force: boolean,
  ): Promise<{ action: 'space.listTargets'; botId: string; targets: WireHostTarget[] }> {
    await this.ensureBot(botId)
    let res: { targets: BotHostTarget[] }
    try {
      res = await this.ctx.port.request('bots.listTargets', {
        botId,
        ...(force ? { force: true } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return { action: 'space.listTargets', botId, targets: projectTargets(res?.targets) }
  }

  private async handleMoveHome(
    botId: string,
    hostId: string,
  ): Promise<{ action: 'space.moveHome'; botId: string; hostId: string; ok: true }> {
    await this.ensureBot(botId)
    const targetsRes = await this.ctx.port
      .request('bots.listTargets', { botId })
      .catch(() => ({ targets: [] as BotHostTarget[] }))
    const target = (targetsRes?.targets ?? []).find(
      (t) => t.hostId === hostId && t.online && !t.self,
    )
    if (!target) throw new PreviewError('conflict')
    try {
      await this.ctx.port.request('bots.moveHome', { botId, hostId })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return { action: 'space.moveHome', botId, hostId, ok: true }
  }

  private async handleInspectImport(data: Record<string, unknown>): Promise<WireImportPreview> {
    const kind = data.kind
    if (kind !== 'zip' && kind !== 'folder') throw new PreviewError('invalid_request')
    const sourceLabel =
      cleanSingleLine(data.label, MAX_FILENAME_CHARS) || (kind === 'zip' ? 'bot.zip' : 'folder')

    let rawFiles: RawImportFile[] = []
    let traversalRejectedCount = 0
    let skippedSymlinks = nonNegInt(data.skippedSymlinks)

    if (kind === 'zip') {
      const zipBytes = decodeBase64Strict(data.base64, MAX_IMPORT_ZIP_BYTES)
      const parsed = parseBoundedZip(zipBytes)
      rawFiles = parsed.files
      traversalRejectedCount = parsed.traversalRejectedCount
      skippedSymlinks += parsed.skippedSymlinks
    } else {
      if (
        !Array.isArray(data.files) ||
        data.files.length === 0 ||
        data.files.length > MAX_IMPORT_ENTRIES
      ) {
        throw new PreviewError('invalid_request')
      }
      let totalBytes = 0
      for (const item of data.files) {
        if (!isRecord(item) || typeof item.path !== 'string')
          throw new PreviewError('invalid_request')
        const normalized = normalizeImportEntryPath(item.path)
        if (!normalized) {
          traversalRejectedCount++
          continue
        }
        const bytes = decodeBase64Strict(item.base64, MAX_IMPORT_ENTRY_BYTES)
        totalBytes += bytes.byteLength
        if (totalBytes > MAX_IMPORT_UNCOMPRESSED_BYTES) throw new PreviewError('invalid_request')
        rawFiles.push({ path: normalized, bytes })
      }
    }

    // Strip a single shared top-level wrapper folder if present (e.g. `my-bot/ROLE.md`).
    if (rawFiles.length > 0) {
      const firstRoot = rawFiles[0]!.path.split('/')[0]
      const allNestedUnderSameRoot =
        firstRoot &&
        firstRoot !== 'memory' &&
        firstRoot !== 'space' &&
        firstRoot !== 'chats' &&
        rawFiles.every((f) => f.path.startsWith(`${firstRoot}/`))
      if (allNestedUnderSameRoot) {
        rawFiles = rawFiles.map((f) => ({
          path: f.path.slice(firstRoot.length + 1),
          bytes: f.bytes,
        }))
      }
    }

    const utf8 = new TextDecoder('utf-8', { fatal: false })
    let botJson: Record<string, unknown> | null = null
    let roleMarkdown = ''
    let roleSource: 'ROLE.md' | 'SOUL.md' | 'none' = 'none'
    const memories: ParsedMemoryImport[] = []
    const spaceFiles: ParsedSpaceFileImport[] = []
    const skippedSecrets: string[] = []

    for (const file of rawFiles) {
      const lower = file.path.toLowerCase()
      if (SECRET_FILE_RE.test(file.path)) {
        skippedSecrets.push(file.path)
        continue
      }
      if (lower === 'bot.json') {
        try {
          const parsed: unknown = JSON.parse(utf8.decode(file.bytes))
          if (isRecord(parsed)) botJson = parsed
        } catch {
          // Ignore malformed bot.json and fall back to ROLE.md / folder name.
        }
        continue
      }
      if (lower === 'role.md') {
        roleMarkdown = cleanMultiline(utf8.decode(file.bytes), BOT_ROLE_CHARS)
        roleSource = 'ROLE.md'
        continue
      }
      if (lower === 'soul.md' && roleSource !== 'ROLE.md') {
        roleMarkdown = cleanMultiline(utf8.decode(file.bytes), BOT_ROLE_CHARS)
        roleSource = 'SOUL.md'
        continue
      }
      if (lower.startsWith('memory/') && lower.endsWith('.md')) {
        const text = utf8.decode(file.bytes)
        if (SECRET_CONTENT_RE.test(text)) {
          skippedSecrets.push(file.path)
          continue
        }
        memories.push(parseMemoryMarkdown(file.path, text))
        continue
      }
      if (lower.startsWith('space/')) {
        const rel = file.path.slice('space/'.length)
        const flatName = cleanSingleLine(rel.replace(/\//g, '__'), MAX_FILENAME_CHARS)
        if (flatName && flatName !== '.' && flatName !== '..') {
          spaceFiles.push({ name: flatName, bytes: file.bytes })
        }
      }
    }

    if (!botJson && roleSource === 'none') {
      throw new PreviewError('not_found')
    }

    const rawName =
      (botJson && typeof botJson.name === 'string' ? botJson.name : '') ||
      sourceLabel.replace(/\.zip$/i, '')
    const rawHandle =
      (botJson && typeof botJson.handle === 'string' ? botJson.handle : '') ||
      slugifyHandle(rawName)
    const description = cleanSingleLine(botJson?.description, BOT_DESCRIPTION_CHARS)
    const rawAvatar = isRecord(botJson?.avatar) ? botJson.avatar : null
    const palette: BotAvatarPalette =
      rawAvatar && typeof rawAvatar.palette === 'string' && PALETTE_SET.has(rawAvatar.palette)
        ? (rawAvatar.palette as BotAvatarPalette)
        : 'fox'
    const preset: BotAvatarPreset =
      rawAvatar && typeof rawAvatar.preset === 'string' && PRESET_SET.has(rawAvatar.preset)
        ? (rawAvatar.preset as BotAvatarPreset)
        : 'fox'
    const candidateAgent = botJson && isRealAgent(botJson.agentId) ? botJson.agentId : null

    const listed = await this.ctx.port
      .request('bots.list', undefined)
      .catch(() => ({ bots: [] as BotView[] }))
    const existing = (listed?.bots ?? []).map((b) => ({ name: b.name, handle: b.handle }))
    const proposed = dedupeIdentity(rawName, rawHandle, existing)

    this.pruneStagedImports()
    const importId = `imp_${randomUUID().replace(/-/g, '').slice(0, 16)}`
    this.stagedImports.set(importId, {
      importId,
      expiresAt: this.now() + MAX_IMPORT_PREVIEW_AGE_MS,
      description,
      palette,
      preset,
      agentId: candidateAgent,
      roleMarkdown,
      memories,
      spaceFiles,
    })

    return {
      action: 'space.inspectImport',
      importId,
      kind,
      sourceLabel,
      proposedName: proposed.name,
      proposedHandle: proposed.handle,
      description,
      palette,
      preset,
      agentId: candidateAgent,
      roleSource,
      rolePreview: roleMarkdown.slice(0, 400),
      roleBytes: Buffer.byteLength(roleMarkdown, 'utf8'),
      memoryCount: memories.length,
      memoryTitles: memories.slice(0, 12).map((m) => m.title),
      spaceFileCount: spaceFiles.length,
      spaceFileNames: spaceFiles.slice(0, 12).map((f) => f.name),
      skippedSecrets: skippedSecrets.slice(0, 20),
      traversalRejectedCount,
      skippedSymlinks,
    }
  }

  private async resolveImportAgent(requested: unknown, staged: AgentId | null): Promise<AgentId> {
    if (requested !== undefined && requested !== null && requested !== '') {
      if (!isRealAgent(requested)) throw new PreviewError('invalid_request')
      return requested
    }
    if (staged) return staged
    const agents = await this.ctx.port
      .request('agents.list', undefined)
      .catch(() => [] as AgentStatus[])
    const ready = agents.find(
      (a) =>
        !a.disabled &&
        !a.uninstalled &&
        (a.state === 'ready' || a.state === 'available') &&
        isRealAgent(a.id),
    )
    if (ready && isRealAgent(ready.id)) return ready.id
    const anyReal = agents.find((a) => !a.disabled && !a.uninstalled && isRealAgent(a.id))
    if (anyReal && isRealAgent(anyReal.id)) return anyReal.id
    throw new PreviewError('agent_unavailable')
  }

  private async handleApplyImport(data: Record<string, unknown>): Promise<{
    action: 'space.applyImport'
    botId: string
    name: string
    handle: string
    memoriesImported: number
    filesImported: number
    warnings: string[]
  }> {
    const importId = safeId(data.importId)
    const staged = this.stagedImports.get(importId)
    if (!staged || staged.expiresAt <= this.now()) {
      this.stagedImports.delete(importId)
      throw new PreviewError('conflict')
    }
    const name = cleanSingleLine(data.name, BOT_NAME_CHARS)
    const handle = typeof data.handle === 'string' ? data.handle.trim() : ''
    if (!name || !BOT_HANDLE_RE.test(handle)) {
      throw new PreviewError('invalid_request')
    }
    const agentId = await this.resolveImportAgent(data.agentId, staged.agentId)

    // Consume preview before mutating host state so it cannot be replayed.
    this.stagedImports.delete(importId)

    // Strictly zero silent project grants and zero credentials on import.
    const draft: BotDraft = {
      name,
      handle,
      ...(staged.description ? { description: staged.description } : {}),
      avatar: { kind: 'preset', preset: staged.preset, palette: staged.palette },
      agentId,
      grants: [],
      roleMarkdown: staged.roleMarkdown,
    }

    let created: BotView
    try {
      created = await this.ctx.port.request('bots.create', draft)
    } catch (error) {
      throw new PreviewError(classifyError(error, 'create_failed'))
    }

    const warnings: string[] = []
    let memoriesImported = 0
    for (const mem of staged.memories) {
      try {
        await this.ctx.port.request('memory.save', {
          scope: { layer: 'bot', botId: created.id },
          id: null,
          draft: { title: mem.title, description: mem.description, body: mem.body },
        })
        memoriesImported++
      } catch {
        if (warnings.length < 10) warnings.push(`memory:${mem.title}`)
      }
    }

    let filesImported = 0
    for (const file of staged.spaceFiles) {
      try {
        const buffer = file.bytes.buffer.slice(
          file.bytes.byteOffset,
          file.bytes.byteOffset + file.bytes.byteLength,
        ) as ArrayBuffer
        await this.ctx.port.request('bots.spaceAdd', {
          botId: created.id,
          name: file.name,
          bytes: buffer,
        })
        filesImported++
      } catch {
        if (warnings.length < 10) warnings.push(`space:${file.name}`)
      }
    }

    return {
      action: 'space.applyImport',
      botId: created.id,
      name: cleanSingleLine(created.name, BOT_NAME_CHARS) || name,
      handle: created.handle,
      memoriesImported,
      filesImported,
      warnings,
    }
  }

  private async handleMigrationDetect(): Promise<{
    action: 'space.migrationDetect'
    sources: { source: MigrationSourceId; label: string; detected: boolean }[]
  }> {
    let res: MigrationDetectResult
    try {
      res = await this.ctx.port.request('migration.detect', undefined)
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    const sources = (res?.sources ?? [])
      .filter((s) => s && MIGRATION_SOURCES.has(s.source))
      .map((s) => ({
        source: s.source,
        label: cleanSingleLine(s.label, 64) || s.source,
        detected: s.detected === true,
      }))
    return { action: 'space.migrationDetect', sources }
  }

  private async handleMigrationScan(data: Record<string, unknown>): Promise<{
    action: 'space.migrationScan'
    planId: string
    source: MigrationSourceId
    sourceLabel: string
    bots: {
      botId: string
      proposedName: string
      proposedHandle: string
      description: string
      roleSource: string
      roleBytes: number
      memoryCount: number
      routineCount: number
      workspaceFileCount: number
      skippedSecretCount: number
      traversalRejectedCount: number
    }[]
  }> {
    const source = data.source
    if (typeof source !== 'string' || !MIGRATION_SOURCES.has(source)) {
      throw new PreviewError('invalid_request')
    }
    const scanId = `botmig_${randomUUID().replace(/-/g, '').slice(0, 12)}`
    this.activeScanId = scanId
    let preview: MigrationPlanPreview
    try {
      preview = await this.ctx.port.request('migration.scan', {
        scanId,
        source: source as MigrationSourceId,
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    } finally {
      if (this.activeScanId === scanId) this.activeScanId = null
    }

    const listed = await this.ctx.port
      .request('bots.list', undefined)
      .catch(() => ({ bots: [] as BotView[] }))
    const existing = (listed?.bots ?? []).map((b) => ({ name: b.name, handle: b.handle }))
    const skippedSecretCount = (preview?.plan?.skipped ?? []).filter(
      (item) => item.category === 'credential' || item.category === 'secret-memory',
    ).length

    const bots = (preview?.plan?.bots ?? []).slice(0, 50).map((b) => {
      const proposed = dedupeIdentity(b.name, b.handle, existing)
      existing.push(proposed)
      return {
        botId: b.id,
        proposedName: proposed.name,
        proposedHandle: proposed.handle,
        description: cleanSingleLine(b.description, BOT_DESCRIPTION_CHARS),
        roleSource: b.roleSource ?? (b.roleMarkdown ? 'SOUL.md' : 'none'),
        roleBytes: Buffer.byteLength(b.roleMarkdown ?? '', 'utf8'),
        memoryCount: Array.isArray(b.memories) ? b.memories.length : 0,
        routineCount: Array.isArray(b.routines) ? b.routines.length : 0,
        workspaceFileCount: nonNegInt(b.workspaceFileCount),
        skippedSecretCount,
        traversalRejectedCount: nonNegInt(b.zipTraversalRejectedCount),
      }
    })

    this.pruneStagedImports()
    const planId = `mig_${randomUUID().replace(/-/g, '').slice(0, 16)}`
    this.stagedPlans.set(planId, {
      planId,
      expiresAt: this.now() + MAX_IMPORT_PREVIEW_AGE_MS,
      preview,
    })

    return {
      action: 'space.migrationScan',
      planId,
      source: source as MigrationSourceId,
      sourceLabel: cleanSingleLine(preview?.sourceLabel, 80) || source,
      bots,
    }
  }

  private async handleMigrationCancelScan(): Promise<{
    action: 'space.migrationCancelScan'
    cancelled: boolean
  }> {
    const scanId = this.activeScanId
    if (!scanId) return { action: 'space.migrationCancelScan', cancelled: false }
    this.activeScanId = null
    const res = await this.ctx.port
      .request('migration.cancelScan', { scanId })
      .catch(() => ({ cancelled: false }))
    return { action: 'space.migrationCancelScan', cancelled: res?.cancelled === true }
  }

  private async handleMigrationApply(data: Record<string, unknown>): Promise<{
    action: 'space.migrationApply'
    botsCreated: number
    botMemoriesImported: number
    botRoutinesCreatedPaused: number
    createdBotIds: string[]
    errors: string[]
  }> {
    const planId = safeId(data.planId)
    const botId = safeId(data.botId)
    const name = cleanSingleLine(data.name, BOT_NAME_CHARS)
    const handle = typeof data.handle === 'string' ? data.handle.trim() : ''
    if (!name || !BOT_HANDLE_RE.test(handle)) throw new PreviewError('invalid_request')

    const staged = this.stagedPlans.get(planId)
    if (!staged || staged.expiresAt <= this.now()) {
      this.stagedPlans.delete(planId)
      throw new PreviewError('conflict')
    }
    const matched = staged.preview.plan.bots.find((b) => b.id === botId)
    if (!matched) throw new PreviewError('not_found')

    this.stagedPlans.delete(planId)
    const narrowedPlan = { ...staged.preview.plan, bots: [matched] }
    let res: MigrationApplyResult
    try {
      res = await this.ctx.port.request('migration.apply', {
        plan: narrowedPlan,
        ...(staged.preview.offlineHandle ? { offlineHandle: staged.preview.offlineHandle } : {}),
        options: {
          importProjects: false,
          importSessions: false,
          importBots: true,
          importRepoInitScripts: false,
          clearCacheAfter: true,
          botOverrides: [
            {
              botId,
              name,
              handle,
              grants: [],
            },
          ],
        },
      })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'create_failed'))
    }
    return {
      action: 'space.migrationApply',
      botsCreated: nonNegInt(res?.botsCreated),
      botMemoriesImported: nonNegInt(res?.botMemoriesImported),
      botRoutinesCreatedPaused: nonNegInt(res?.botRoutinesCreatedPaused),
      createdBotIds: (res?.createdBotIds ?? []).filter(
        (v): v is string => typeof v === 'string' && !hasControlOrSurrogate(v),
      ),
      errors: (res?.errors ?? []).slice(0, 5).map((e) => cleanSingleLine(e, 160)),
    }
  }

  private async handleDeleteBot(
    botId: string,
    keepSessions: boolean,
  ): Promise<{ action: 'space.deleteBot'; botId: string; ok: true }> {
    await this.ensureBot(botId)
    try {
      await this.ctx.port.request('bots.delete', { botId, keepSessions })
    } catch (error) {
      throw new PreviewError(classifyError(error, 'request_failed'))
    }
    return { action: 'space.deleteBot', botId, ok: true }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'bot.memoryProposals') {
      if (typeof event.botId === 'string' && event.botId && !hasControlOrSurrogate(event.botId)) {
        this.ctx.emit(0, {
          event: 'space.memoryProposals',
          botId: event.botId,
          proposals: projectProposals(event.proposals),
        })
      }
      return
    }
    if (event.type === 'memory.changed') {
      const scope = (event as { scope?: { layer?: string; botId?: string } }).scope
      if (!scope || scope.layer === 'bot') {
        const botId =
          scope?.layer === 'bot' &&
          typeof scope.botId === 'string' &&
          scope.botId &&
          !hasControlOrSurrogate(scope.botId)
            ? scope.botId
            : null
        this.ctx.emit(0, {
          event: 'space.memoryChanged',
          botId,
        })
      }
    }
  }

  close(): void {
    this.closing = true
    this.activeScanId = null
    this.stagedImports.clear()
    this.stagedPlans.clear()
  }
}
